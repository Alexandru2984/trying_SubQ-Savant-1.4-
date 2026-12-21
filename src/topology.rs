//! Unified hardware topology and capability discovery.
//!
//! The graph is assembled only from relationships the operating system already
//! reports: sysfs package/core/sibling topology, NUMA ids, cache CPU lists,
//! PCI upstream bridges, USB parent topology names and explicit inventory
//! entries. Missing relationships are omitted rather than inferred from counts.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::evidence::CapabilityState;
use crate::model::Availability;
use crate::model::devices::PciDevice;
use crate::model::snapshot::{Inventory, Snapshot};
use crate::platform::linux::cpu_diag::parse_cpu_list;

pub const MAX_TOPOLOGY_NODES: usize = 4096;
pub const MAX_TOPOLOGY_DETAIL_CHARS: usize = 256;

/// One hardware layer in the topology tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyKind {
    System,
    Cpu,
    CpuPackage,
    CpuCore,
    LogicalCpu,
    NumaNode,
    Cache,
    Memory,
    MemoryController,
    MemoryModule,
    SwapDevice,
    PciBridge,
    PciDevice,
    Gpu,
    StorageController,
    StorageDevice,
    Filesystem,
    UsbController,
    UsbDevice,
    NetworkAdapter,
    AudioDevice,
    Battery,
    PowerSupply,
    SensorChip,
    CoolingDevice,
}

impl TopologyKind {
    pub const ALL: [Self; 25] = [
        Self::System,
        Self::Cpu,
        Self::CpuPackage,
        Self::CpuCore,
        Self::LogicalCpu,
        Self::NumaNode,
        Self::Cache,
        Self::Memory,
        Self::MemoryController,
        Self::MemoryModule,
        Self::SwapDevice,
        Self::PciBridge,
        Self::PciDevice,
        Self::Gpu,
        Self::StorageController,
        Self::StorageDevice,
        Self::Filesystem,
        Self::UsbController,
        Self::UsbDevice,
        Self::NetworkAdapter,
        Self::AudioDevice,
        Self::Battery,
        Self::PowerSupply,
        Self::SensorChip,
        Self::CoolingDevice,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Cpu => "cpu",
            Self::CpuPackage => "cpu_package",
            Self::CpuCore => "cpu_core",
            Self::LogicalCpu => "logical_cpu",
            Self::NumaNode => "numa_node",
            Self::Cache => "cache",
            Self::Memory => "memory",
            Self::MemoryController => "memory_controller",
            Self::MemoryModule => "memory_module",
            Self::SwapDevice => "swap_device",
            Self::PciBridge => "pci_bridge",
            Self::PciDevice => "pci_device",
            Self::Gpu => "gpu",
            Self::StorageController => "storage_controller",
            Self::StorageDevice => "storage_device",
            Self::Filesystem => "filesystem",
            Self::UsbController => "usb_controller",
            Self::UsbDevice => "usb_device",
            Self::NetworkAdapter => "network_adapter",
            Self::AudioDevice => "audio_device",
            Self::Battery => "battery",
            Self::PowerSupply => "power_supply",
            Self::SensorChip => "sensor_chip",
            Self::CoolingDevice => "cooling_device",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::System => "topology.system",
            Self::Cpu => "topology.cpu",
            Self::CpuPackage => "topology.cpu_package",
            Self::CpuCore => "topology.cpu_core",
            Self::LogicalCpu => "topology.logical_cpu",
            Self::NumaNode => "topology.numa_node",
            Self::Cache => "topology.cache",
            Self::Memory => "topology.memory",
            Self::MemoryController => "topology.memory_controller",
            Self::MemoryModule => "topology.memory_module",
            Self::SwapDevice => "topology.swap_device",
            Self::PciBridge => "topology.pci_bridge",
            Self::PciDevice => "topology.pci_device",
            Self::Gpu => "topology.gpu",
            Self::StorageController => "topology.storage_controller",
            Self::StorageDevice => "topology.storage_device",
            Self::Filesystem => "topology.filesystem",
            Self::UsbController => "topology.usb_controller",
            Self::UsbDevice => "topology.usb_device",
            Self::NetworkAdapter => "topology.network_adapter",
            Self::AudioDevice => "topology.audio_device",
            Self::Battery => "topology.battery",
            Self::PowerSupply => "topology.power_supply",
            Self::SensorChip => "topology.sensor_chip",
            Self::CoolingDevice => "topology.cooling_device",
        }
    }
}

/// Cross-tree relationships that are not simple parent/child edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyRelation {
    MemberOfNuma,
    SharedCache,
    SensorOf,
    PowerSourceFor,
    TelemetryFor,
}

impl TopologyRelation {
    pub fn slug(self) -> &'static str {
        match self {
            Self::MemberOfNuma => "member_of_numa",
            Self::SharedCache => "shared_cache",
            Self::SensorOf => "sensor_of",
            Self::PowerSourceFor => "power_source_for",
            Self::TelemetryFor => "telemetry_for",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopologyNode {
    pub id: String,
    pub kind: TopologyKind,
    pub label: String,
    pub parent: Option<String>,
    pub details: Vec<(String, String)>,
    pub sensor_ids: Vec<String>,
    pub availability: Availability,
}

/// How firmly an edge is established.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeCertainty {
    /// Reported directly by a kernel or firmware interface.
    #[default]
    Observed,
    /// Derived from naming or ordering rather than an explicit link.
    Inferred,
    /// The source could not be enumerated or contradicted itself.
    Uncertain,
}

impl EdgeCertainty {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Inferred => "inferred",
            Self::Uncertain => "uncertain",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyEdge {
    pub from: String,
    pub to: String,
    pub relation: TopologyRelation,
    /// How firmly the relationship is established.
    #[serde(default)]
    pub certainty: EdgeCertainty,
    /// Interface or mechanism that reported the relationship.
    #[serde(default)]
    pub provenance: String,
    /// Observation time of the underlying snapshot.
    #[serde(default)]
    pub observed_at_ms: u64,
}

impl TopologyEdge {
    /// True only for an explicitly reported relationship.
    pub fn is_confirmed(&self) -> bool {
        self.certainty == EdgeCertainty::Observed
    }
}

fn relation_provenance(relation: TopologyRelation) -> &'static str {
    match relation {
        TopologyRelation::MemberOfNuma => "sysfs cpulist + numa_node",
        TopologyRelation::SharedCache => "sysfs cache shared_cpu_list",
        TopologyRelation::SensorOf => "hwmon/thermal sensor association",
        TopologyRelation::PowerSourceFor => "power_supply scope",
        TopologyRelation::TelemetryFor => "collector metric-to-device mapping",
    }
}

/// Explicit capability report. It never turns an unavailable interface into a
/// successful one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareCapability {
    pub id: String,
    pub subsystem: String,
    pub state: CapabilityState,
    pub detail: String,
    pub source: String,
}

/// Complete topology document for one inventory/snapshot pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareTopology {
    pub generated_at_ms: u64,
    pub nodes: Vec<TopologyNode>,
    pub edges: Vec<TopologyEdge>,
    pub capabilities: Vec<HardwareCapability>,
    pub limitations: Vec<String>,
}

impl HardwareTopology {
    pub fn node(&self, id: &str) -> Option<&TopologyNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn children(&self, parent: &str) -> impl Iterator<Item = &TopologyNode> {
        self.nodes
            .iter()
            .filter(move |node| node.parent.as_deref() == Some(parent))
    }

    pub fn search(&self, query: &str) -> Vec<&TopologyNode> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.nodes.iter().collect();
        }
        self.nodes
            .iter()
            .filter(|node| {
                node.label.to_ascii_lowercase().contains(&needle)
                    || node.kind.slug().contains(&needle)
                    || node.details.iter().any(|(key, value)| {
                        key.to_ascii_lowercase().contains(&needle)
                            || value.to_ascii_lowercase().contains(&needle)
                    })
            })
            .collect()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Build the topology graph from static inventory and the latest coherent
/// snapshot.
pub fn build(inventory: &Inventory, snapshot: &Snapshot) -> HardwareTopology {
    let mut builder = Builder::new(inventory, snapshot);
    builder.add_system();
    builder.add_cpu();
    builder.add_memory();
    builder.add_pci();
    builder.add_usb();
    builder.add_gpus();
    builder.add_storage();
    builder.add_network();
    builder.add_batteries();
    builder.add_sensor_chips();
    builder.add_cooling_devices();
    builder.add_collector_capabilities();
    builder.finish()
}

struct Builder<'a> {
    inventory: &'a Inventory,
    snapshot: &'a Snapshot,
    nodes: Vec<TopologyNode>,
    edges: Vec<TopologyEdge>,
    capabilities: Vec<HardwareCapability>,
    ids: HashSet<String>,
    limitations: Vec<String>,
    cpu_locations: HashMap<u32, (u32, u32)>,
}

impl<'a> Builder<'a> {
    fn new(inventory: &'a Inventory, snapshot: &'a Snapshot) -> Self {
        Self {
            inventory,
            snapshot,
            nodes: Vec::new(),
            edges: Vec::new(),
            capabilities: Vec::new(),
            ids: HashSet::new(),
            limitations: Vec::new(),
            cpu_locations: HashMap::new(),
        }
    }

    fn finish(self) -> HardwareTopology {
        HardwareTopology {
            generated_at_ms: self.snapshot.sampled_at_ms,
            nodes: self.nodes,
            edges: self.edges,
            capabilities: self.capabilities,
            limitations: self.limitations,
        }
    }

    fn add_node(&mut self, mut node: TopologyNode) -> Option<String> {
        if self.nodes.len() >= MAX_TOPOLOGY_NODES {
            self.limitations
                .push("Topology node limit reached; further devices were omitted".to_string());
            return None;
        }
        node.label = bounded(&node.label);
        node.details = node
            .details
            .into_iter()
            .map(|(key, value)| (bounded(&key), bounded(&value)))
            .collect();
        node.sensor_ids = node
            .sensor_ids
            .into_iter()
            .map(|sensor| bounded(&sensor))
            .collect();
        if !self.ids.insert(node.id.clone()) {
            // A later collection may enrich an existing node (for example the
            // NUMA distance matrix after the CPU topology created the node).
            if let Some(existing) = self
                .nodes
                .iter_mut()
                .find(|existing| existing.id == node.id)
            {
                for detail in node.details {
                    if !existing.details.iter().any(|(key, _)| key == &detail.0) {
                        existing.details.push(detail);
                    }
                }
                for sensor in node.sensor_ids {
                    if !existing.sensor_ids.contains(&sensor) {
                        existing.sensor_ids.push(sensor);
                    }
                }
                if node.availability != Availability::NotSampled {
                    existing.availability = node.availability;
                }
            }
            return Some(node.id);
        }
        let id = node.id.clone();
        self.nodes.push(node);
        Some(id)
    }

    fn add_edge(&mut self, from: String, to: String, relation: TopologyRelation) {
        self.add_edge_with_certainty(from, to, relation, EdgeCertainty::Observed);
    }

    fn add_edge_with_certainty(
        &mut self,
        from: String,
        to: String,
        relation: TopologyRelation,
        certainty: EdgeCertainty,
    ) {
        if from != to
            && !self
                .edges
                .iter()
                .any(|edge| edge.from == from && edge.to == to && edge.relation == relation)
        {
            self.edges.push(TopologyEdge {
                from,
                to,
                relation,
                certainty,
                provenance: relation_provenance(relation).to_string(),
                observed_at_ms: self.snapshot.sampled_at_ms,
            });
        }
    }

    fn add_capability(
        &mut self,
        id: &str,
        subsystem: &str,
        state: CapabilityState,
        detail: impl Into<String>,
        source: &str,
    ) {
        self.capabilities.push(HardwareCapability {
            id: id.to_string(),
            subsystem: subsystem.to_string(),
            state,
            detail: bounded(&detail.into()),
            source: source.to_string(),
        });
    }

    fn add_system(&mut self) {
        self.add_node(TopologyNode {
            id: "system".to_string(),
            kind: TopologyKind::System,
            label: self
                .inventory
                .dmi
                .system_model
                .clone()
                .unwrap_or_else(|| "HardwareScope system".to_string()),
            parent: None,
            details: vec![
                (
                    "architecture".to_string(),
                    self.inventory.cpu.architecture.clone(),
                ),
                (
                    "kernel".to_string(),
                    self.inventory
                        .os
                        .kernel
                        .clone()
                        .unwrap_or_else(|| "unavailable".to_string()),
                ),
                (
                    "operating system".to_string(),
                    self.inventory
                        .os
                        .name
                        .clone()
                        .unwrap_or_else(|| "unavailable".to_string()),
                ),
            ],
            sensor_ids: Vec::new(),
            availability: Availability::Available,
        });
    }

    fn add_cpu(&mut self) {
        let cpu = &self.inventory.cpu;
        let cpu_id = self
            .add_node(TopologyNode {
                id: "cpu".to_string(),
                kind: TopologyKind::Cpu,
                label: cpu.model_name.clone().unwrap_or_else(|| "CPU".to_string()),
                parent: Some("system".to_string()),
                details: vec![
                    (
                        "vendor".to_string(),
                        cpu.vendor
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    ("architecture".to_string(), cpu.architecture.clone()),
                    (
                        "physical packages".to_string(),
                        cpu.physical_packages.to_string(),
                    ),
                    ("physical cores".to_string(), cpu.physical_cores.to_string()),
                    (
                        "logical processors".to_string(),
                        cpu.logical_processors.to_string(),
                    ),
                    (
                        "governor".to_string(),
                        cpu.governor
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "driver".to_string(),
                        cpu.frequency_driver
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "energy performance preference".to_string(),
                        cpu.energy_performance_preference
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "energy performance choices".to_string(),
                        if cpu.energy_performance_available_preferences.is_empty() {
                            "unavailable".to_string()
                        } else {
                            cpu.energy_performance_available_preferences.join(", ")
                        },
                    ),
                    (
                        "hardware frequency limits".to_string(),
                        frequency_pair(
                            cpu.hardware_min_frequency_hz,
                            cpu.hardware_max_frequency_hz,
                        ),
                    ),
                    (
                        "configured scaling limits".to_string(),
                        frequency_pair(cpu.scaling_min_frequency_hz, cpu.scaling_max_frequency_hz),
                    ),
                    (
                        "base frequency".to_string(),
                        cpu.base_frequency_hz
                            .map(|hz| format!("{:.0} Hz", hz))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "available frequencies".to_string(),
                        if cpu.available_frequencies_hz.is_empty() {
                            "unavailable".to_string()
                        } else {
                            format!("{} reported", cpu.available_frequencies_hz.len())
                        },
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: if cpu.logical_processors > 0 {
                    Availability::Available
                } else {
                    Availability::Unsupported
                },
            })
            .unwrap_or_else(|| "cpu".to_string());

        if cpu.topology.packages.is_empty() {
            self.limitations.push(
                "Package/core/sibling topology was not exposed; only CPU-level counts are shown"
                    .to_string(),
            );
            self.add_capability(
                "cpu.topology",
                "CPU",
                CapabilityState::Unsupported,
                "sysfs CPU topology was not available",
                "/sys/devices/system/cpu",
            );
        } else {
            self.add_capability(
                "cpu.topology",
                "CPU",
                CapabilityState::Supported,
                format!(
                    "{} package(s), {} core(s)",
                    cpu.topology.packages.len(),
                    cpu.topology
                        .packages
                        .iter()
                        .map(|package| package.cores.len())
                        .sum::<usize>()
                ),
                "/sys/devices/system/cpu",
            );
        }
        let frequency_supported = cpu.hardware_min_frequency_hz.is_some()
            || cpu.hardware_max_frequency_hz.is_some()
            || cpu.scaling_min_frequency_hz.is_some()
            || cpu.scaling_max_frequency_hz.is_some()
            || cpu.base_frequency_hz.is_some()
            || !cpu.available_frequencies_hz.is_empty();
        self.add_capability(
            "cpu.frequency_limits",
            "CPU",
            if frequency_supported {
                CapabilityState::Supported
            } else {
                CapabilityState::Unsupported
            },
            if frequency_supported {
                format!(
                    "{} advertised step(s); hardware {}; configured {}",
                    cpu.available_frequencies_hz.len(),
                    frequency_pair(cpu.hardware_min_frequency_hz, cpu.hardware_max_frequency_hz),
                    frequency_pair(cpu.scaling_min_frequency_hz, cpu.scaling_max_frequency_hz)
                )
            } else {
                "cpufreq limits were not exposed".to_string()
            },
            "/sys/devices/system/cpu/cpu0/cpufreq",
        );
        self.add_capability(
            "cpu.energy_performance",
            "CPU",
            if cpu.energy_performance_preference.is_some() {
                CapabilityState::Supported
            } else {
                CapabilityState::Unsupported
            },
            cpu.energy_performance_preference
                .clone()
                .unwrap_or_else(|| "energy-performance preference was not exposed".to_string()),
            "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
        );

        for package in &cpu.topology.packages {
            let package_id = format!("cpu-package-{}", package.id);
            self.add_node(TopologyNode {
                id: package_id.clone(),
                kind: TopologyKind::CpuPackage,
                label: format!("CPU package {}", package.id),
                parent: Some(cpu_id.clone()),
                details: vec![("cores".to_string(), package.cores.len().to_string())],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
            for core in &package.cores {
                let core_id = format!("cpu-core-{}-{}", package.id, core.id);
                self.add_node(TopologyNode {
                    id: core_id.clone(),
                    kind: TopologyKind::CpuCore,
                    label: format!("Core {} (package {})", core.id, package.id),
                    parent: Some(package_id.clone()),
                    details: vec![
                        (
                            "numa node".to_string(),
                            core.numa_node
                                .map(|node| node.to_string())
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        (
                            "core class".to_string(),
                            core.core_class
                                .clone()
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        (
                            "siblings".to_string(),
                            core.siblings
                                .iter()
                                .map(u32::to_string)
                                .collect::<Vec<_>>()
                                .join(","),
                        ),
                    ],
                    sensor_ids: Vec::new(),
                    availability: Availability::Available,
                });
                if let Some(numa) = core.numa_node {
                    let numa_id = format!("numa-{numa}");
                    self.add_node(TopologyNode {
                        id: numa_id.clone(),
                        kind: TopologyKind::NumaNode,
                        label: format!("NUMA node {numa}"),
                        parent: Some("system".to_string()),
                        details: Vec::new(),
                        sensor_ids: Vec::new(),
                        availability: Availability::Available,
                    });
                    self.add_edge(core_id.clone(), numa_id, TopologyRelation::MemberOfNuma);
                }
                for sibling in &core.siblings {
                    self.cpu_locations.insert(*sibling, (package.id, core.id));
                    self.add_node(TopologyNode {
                        id: format!("cpu-logical-{sibling}"),
                        kind: TopologyKind::LogicalCpu,
                        label: format!("Logical CPU {sibling}"),
                        parent: Some(core_id.clone()),
                        details: vec![
                            (
                                "offline".to_string(),
                                cpu.topology.offline_cpus.contains(sibling).to_string(),
                            ),
                            (
                                "numa node".to_string(),
                                core.numa_node
                                    .map(|node| node.to_string())
                                    .unwrap_or_else(|| "unavailable".to_string()),
                            ),
                        ],
                        sensor_ids: Vec::new(),
                        availability: if cpu.topology.offline_cpus.contains(sibling) {
                            Availability::Disabled
                        } else {
                            Availability::Available
                        },
                    });
                }
            }
        }

        for (index, cache) in cpu.caches.iter().enumerate() {
            let shared = cache
                .shared_cpu_list
                .as_deref()
                .map(parse_cpu_list)
                .unwrap_or_default();
            let parent = self.cache_parent(&shared);
            let cache_id = format!("cache-{index}-L{}", cache.level);
            self.add_node(TopologyNode {
                id: cache_id.clone(),
                kind: TopologyKind::Cache,
                label: format!("L{} {}", cache.level, cache.kind),
                parent: Some(parent),
                details: vec![
                    ("level".to_string(), cache.level.to_string()),
                    ("kind".to_string(), cache.kind.clone()),
                    (
                        "size".to_string(),
                        cache
                            .size_bytes
                            .map(|size| format!("{size} bytes"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "shared CPUs".to_string(),
                        cache
                            .shared_cpu_list
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
            for cpu in shared {
                self.add_edge(
                    cache_id.clone(),
                    format!("cpu-logical-{cpu}"),
                    TopologyRelation::SharedCache,
                );
            }
        }

        for numa in &self.snapshot.memory.numa_nodes {
            let id = format!("numa-{}", numa.node);
            let distance = if numa.distance.is_empty() {
                "unavailable".to_string()
            } else {
                numa.distance
                    .iter()
                    .enumerate()
                    .take(64)
                    .map(|(node, value)| format!("{node}:{value}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            self.add_node(TopologyNode {
                id: id.clone(),
                kind: TopologyKind::NumaNode,
                label: format!("NUMA node {}", numa.node),
                parent: Some("system".to_string()),
                details: vec![
                    ("total".to_string(), format!("{} bytes", numa.total_bytes)),
                    ("free".to_string(), format!("{} bytes", numa.free_bytes)),
                    ("distance".to_string(), distance),
                    (
                        "cpulist".to_string(),
                        numa.cpulist
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
            for cpu in numa
                .cpulist
                .as_deref()
                .map(parse_cpu_list)
                .unwrap_or_default()
            {
                self.add_edge(
                    format!("cpu-logical-{cpu}"),
                    id.clone(),
                    TopologyRelation::MemberOfNuma,
                );
            }
        }
        let numa_state = if self.snapshot.memory.numa_nodes.is_empty() {
            CapabilityState::Unsupported
        } else if self
            .snapshot
            .memory
            .numa_nodes
            .iter()
            .any(|node| !node.distance.is_empty())
        {
            CapabilityState::Supported
        } else {
            CapabilityState::TemporarilyUnavailable
        };
        self.add_capability(
            "numa.topology",
            "Memory",
            numa_state,
            if numa_state == CapabilityState::Supported {
                format!(
                    "{} NUMA node(s) with distance matrix",
                    self.snapshot.memory.numa_nodes.len()
                )
            } else {
                "NUMA distance matrix is unavailable".to_string()
            },
            "/sys/devices/system/node",
        );
    }

    fn cache_parent(&self, shared: &[u32]) -> String {
        let mut packages = HashSet::new();
        let mut cores = HashSet::new();
        for cpu in shared {
            if let Some((package, core)) = self.cpu_locations.get(cpu) {
                packages.insert(*package);
                cores.insert((*package, *core));
            }
        }
        match (packages.len(), cores.len()) {
            (1, 1) => {
                let (package, core) = cores.into_iter().next().unwrap_or((0, 0));
                format!("cpu-core-{package}-{core}")
            }
            (1, _) => {
                let package = packages.into_iter().next().unwrap_or(0);
                format!("cpu-package-{package}")
            }
            _ => "cpu".to_string(),
        }
    }

    fn add_memory(&mut self) {
        let memory_id = self
            .add_node(TopologyNode {
                id: "memory".to_string(),
                kind: TopologyKind::Memory,
                label: "System memory".to_string(),
                parent: Some("system".to_string()),
                details: vec![
                    (
                        "installed".to_string(),
                        self.inventory.total_memory_bytes.to_string(),
                    ),
                    (
                        "available".to_string(),
                        self.snapshot
                            .memory
                            .available_bytes
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "swap total".to_string(),
                        self.snapshot.memory.swap_total_bytes.to_string(),
                    ),
                    (
                        "pressure some avg10".to_string(),
                        self.snapshot
                            .memory
                            .pressure_some_avg10
                            .map(|value| format!("{value:.2}"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            })
            .unwrap_or_else(|| "memory".to_string());
        let availability = self.inventory.memory_devices.availability;
        self.add_capability(
            "memory.modules",
            "Memory",
            capability_from_availability(availability),
            format!(
                "{} SMBIOS memory device(s)",
                self.inventory.memory_devices.devices.len()
            ),
            "/sys/firmware/dmi/tables",
        );
        for (index, device) in self.inventory.memory_devices.devices.iter().enumerate() {
            self.add_node(TopologyNode {
                id: format!("memory-module-{index}"),
                kind: TopologyKind::MemoryModule,
                label: device
                    .slot
                    .clone()
                    .unwrap_or_else(|| format!("Memory module {}", index + 1)),
                parent: Some(memory_id.clone()),
                details: vec![
                    (
                        "size".to_string(),
                        device
                            .size_bytes
                            .map(|value| format!("{value} bytes"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "type".to_string(),
                        device
                            .memory_type
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "configured speed MT/s".to_string(),
                        device
                            .configured_speed_mt_s
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "manufacturer".to_string(),
                        device
                            .manufacturer
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "bank locator".to_string(),
                        device
                            .bank_locator
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "part number".to_string(),
                        device
                            .part_number
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: device.availability,
            });
        }
        for edac in self.snapshot.memory.edac.iter().take(64) {
            self.add_node(TopologyNode {
                id: format!("edac-{}", edac.identifier().replace(':', "-")),
                kind: if edac.dimm.is_some() {
                    TopologyKind::MemoryModule
                } else {
                    TopologyKind::MemoryController
                },
                label: edac
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("EDAC {}", edac.identifier())),
                parent: Some(memory_id.clone()),
                details: vec![
                    ("controller".to_string(), edac.controller.clone()),
                    (
                        "location".to_string(),
                        edac.location
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "memory type".to_string(),
                        edac.memory_type
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "corrected errors".to_string(),
                        edac.corrected_errors
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "uncorrected errors".to_string(),
                        edac.uncorrected_errors
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: edac.availability,
            });
        }
        for device in self.snapshot.memory.swap_devices.iter().take(64) {
            self.add_node(TopologyNode {
                id: device.stable_id(),
                kind: TopologyKind::SwapDevice,
                label: crate::report::redact_path(&device.name),
                parent: Some(memory_id.clone()),
                details: vec![
                    ("kind".to_string(), device.kind.slug().to_string()),
                    ("size".to_string(), format!("{} bytes", device.size_bytes)),
                    ("used".to_string(), format!("{} bytes", device.used_bytes)),
                    (
                        "used percent".to_string(),
                        device
                            .used_percent()
                            .map(|value| format!("{value:.1} %"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    ("priority".to_string(), device.priority.to_string()),
                ],
                sensor_ids: Vec::new(),
                availability: device.availability,
            });
        }
        let (ecc_state, ecc_detail) = if self.snapshot.memory.edac.is_empty() {
            (
                CapabilityState::Unsupported,
                "EDAC memory-error counters are not exposed".to_string(),
            )
        } else if self
            .snapshot
            .memory
            .edac
            .iter()
            .any(|edac| edac.availability == Availability::PermissionRestricted)
        {
            (
                CapabilityState::PermissionRestricted,
                "Some EDAC counters require permission HardwareScope does not request".to_string(),
            )
        } else if self
            .snapshot
            .memory
            .edac
            .iter()
            .any(|edac| edac.availability == Availability::Available)
        {
            (
                CapabilityState::Supported,
                format!("{} EDAC counter row(s)", self.snapshot.memory.edac.len()),
            )
        } else {
            (
                CapabilityState::TemporarilyUnavailable,
                "EDAC counters exist but were not readable".to_string(),
            )
        };
        self.add_capability(
            "memory.ecc",
            "Memory",
            ecc_state,
            ecc_detail,
            "/sys/devices/system/edac/mc",
        );
        let swap_supported = !self.snapshot.memory.swap_devices.is_empty()
            || self.snapshot.memory.swap_total_bytes > 0;
        self.add_capability(
            "memory.swap",
            "Memory",
            if swap_supported {
                CapabilityState::Supported
            } else {
                CapabilityState::Unsupported
            },
            if swap_supported {
                format!(
                    "{} swap area(s), {} bytes total",
                    self.snapshot.memory.swap_devices.len(),
                    self.snapshot.memory.swap_total_bytes
                )
            } else {
                "No swap area configured".to_string()
            },
            "/proc/swaps",
        );
    }

    fn add_pci(&mut self) {
        if self.inventory.pci_devices.is_empty() {
            self.add_capability(
                "pci.inventory",
                "PCI",
                CapabilityState::NotDetected,
                "No PCI devices were discovered",
                "/sys/bus/pci/devices",
            );
            return;
        }
        self.add_capability(
            "pci.inventory",
            "PCI",
            CapabilityState::Supported,
            format!("{} PCI function(s)", self.inventory.pci_devices.len()),
            "/sys/bus/pci/devices",
        );
        let known: HashSet<String> = self
            .inventory
            .pci_devices
            .iter()
            .map(|device| device.address.clone())
            .collect();
        for device in &self.inventory.pci_devices {
            let parent = device
                .parent
                .as_ref()
                .filter(|parent| known.contains(parent.as_str()))
                .map(|parent| format!("pci-{parent}"))
                .or_else(|| Some("system".to_string()));
            let kind = pci_kind(device);
            self.add_node(TopologyNode {
                id: format!("pci-{}", device.address),
                kind,
                label: format!("{} {}", device.address, device.class_name),
                parent,
                details: vec![
                    (
                        "vendor:device".to_string(),
                        format!("{:04x}:{:04x}", device.vendor_id, device.device_id),
                    ),
                    (
                        "driver".to_string(),
                        device
                            .driver
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "numa node".to_string(),
                        device
                            .numa_node
                            .map(|node| node.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "IOMMU group".to_string(),
                        device
                            .iommu_group
                            .map(|group| group.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "current link".to_string(),
                        pci_link(
                            device.current_link_speed.as_deref(),
                            device.current_link_width,
                        ),
                    ),
                    (
                        "maximum link".to_string(),
                        pci_link(device.max_link_speed.as_deref(), device.max_link_width),
                    ),
                    (
                        "AER counters".to_string(),
                        if device.aer.availability == Availability::Available {
                            format!(
                                "correctable {} · nonfatal {} · fatal {}",
                                device.aer.correctable_total(),
                                device.aer.nonfatal_total(),
                                device.aer.fatal_total()
                            )
                        } else {
                            format!("{:?}", device.aer.availability)
                        },
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
        }
        let aer_state = if self
            .inventory
            .pci_devices
            .iter()
            .any(|device| device.aer.availability == Availability::Available)
        {
            CapabilityState::Supported
        } else if self
            .inventory
            .pci_devices
            .iter()
            .any(|device| device.aer.availability == Availability::PermissionRestricted)
        {
            CapabilityState::PermissionRestricted
        } else {
            CapabilityState::Unsupported
        };
        self.add_capability(
            "pcie.aer",
            "PCI",
            aer_state,
            if aer_state == CapabilityState::Supported {
                "PCIe AER counters are exposed".to_string()
            } else {
                "PCIe AER counters are unavailable or unsupported".to_string()
            },
            "/sys/bus/pci/devices/*/aer_dev_*",
        );
    }

    fn add_usb(&mut self) {
        if self.inventory.usb_devices.is_empty() {
            self.add_capability(
                "usb.inventory",
                "USB",
                CapabilityState::NotDetected,
                "No USB devices were discovered",
                "/sys/bus/usb/devices",
            );
            return;
        }
        self.add_capability(
            "usb.inventory",
            "USB",
            CapabilityState::Supported,
            format!("{} USB device(s)", self.inventory.usb_devices.len()),
            "/sys/bus/usb/devices",
        );
        let known: HashSet<&str> = self
            .inventory
            .usb_devices
            .iter()
            .map(|device| device.topology.as_str())
            .collect();
        for device in &self.inventory.usb_devices {
            let parent = device
                .parent
                .as_deref()
                .filter(|parent| known.contains(parent))
                .map(|parent| format!("usb-{parent}"))
                .or_else(|| Some("system".to_string()));
            self.add_node(TopologyNode {
                id: format!("usb-{}", device.topology),
                kind: if device.is_hub {
                    TopologyKind::UsbController
                } else {
                    TopologyKind::UsbDevice
                },
                label: device
                    .product
                    .clone()
                    .unwrap_or_else(|| format!("USB {}", device.topology)),
                parent,
                details: vec![
                    (
                        "class".to_string(),
                        format!("{} ({})", device.class_name, device.class_id),
                    ),
                    (
                        "vendor:product".to_string(),
                        format!(
                            "{:04x}:{:04x}",
                            device.vendor_id.unwrap_or(0),
                            device.product_id.unwrap_or(0)
                        ),
                    ),
                    (
                        "speed".to_string(),
                        device
                            .speed_mbps
                            .map(|speed| format!("{speed} Mbit/s"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "driver".to_string(),
                        device
                            .driver
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "declared power".to_string(),
                        device
                            .max_power_ma
                            .map(|power| format!("{power} mA"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
        }
    }

    fn add_gpus(&mut self) {
        let (nvml_state, nvml_detail) = match self.snapshot.gpu_nvml_status.as_deref() {
            Some("available") => (
                CapabilityState::Supported,
                "NVML telemetry is available".to_string(),
            ),
            Some("not queried yet") => (
                CapabilityState::NotDetected,
                "NVML has not been queried yet".to_string(),
            ),
            Some(status) if status.contains("unavailable") => {
                (CapabilityState::Unsupported, status.to_string())
            }
            Some(status) => (CapabilityState::Unsupported, status.to_string()),
            None => (
                CapabilityState::NotDetected,
                "GPU collector did not report NVML status".to_string(),
            ),
        };
        self.add_capability("gpu.nvml", "GPU", nvml_state, nvml_detail, "NVML");
        if self.inventory.gpus.is_empty() {
            self.add_capability(
                "gpu.inventory",
                "GPU",
                CapabilityState::NotDetected,
                "No GPU was discovered",
                "/sys/class/drm",
            );
            return;
        }
        let telemetry = if self.snapshot.gpu_fresh {
            CapabilityState::Supported
        } else {
            CapabilityState::Stale
        };
        self.add_capability(
            "gpu.inventory",
            "GPU",
            CapabilityState::Supported,
            format!("{} GPU(s)", self.inventory.gpus.len()),
            "/sys/class/drm",
        );
        self.add_capability(
            "gpu.telemetry",
            "GPU",
            telemetry,
            if self.snapshot.gpu_fresh {
                "GPU telemetry is fresh for this snapshot"
            } else {
                "GPU telemetry is cached or unavailable for this snapshot"
            },
            "snapshot.gpus",
        );
        let engine_state =
            if self
                .snapshot
                .gpus
                .iter()
                .any(|gpu| gpu.engine_utilization.availability == Availability::Available)
            {
                CapabilityState::Supported
            } else if self.snapshot.gpus.iter().any(|gpu| {
                gpu.engine_utilization.availability == Availability::PermissionRestricted
            }) {
                CapabilityState::PermissionRestricted
            } else {
                CapabilityState::Unsupported
            };
        self.add_capability(
            "gpu.engine_utilization",
            "GPU",
            engine_state,
            if engine_state == CapabilityState::Supported {
                "Encoder/decoder engine utilization is exposed".to_string()
            } else {
                "Engine-specific utilization is not exposed by the available interfaces".to_string()
            },
            "NVML/DRM hwmon",
        );
        let throttle_state = if self
            .snapshot
            .gpus
            .iter()
            .any(|gpu| gpu.throttle.availability == Availability::Available)
        {
            CapabilityState::Supported
        } else if self
            .snapshot
            .gpus
            .iter()
            .any(|gpu| gpu.throttle.availability == Availability::PermissionRestricted)
        {
            CapabilityState::PermissionRestricted
        } else {
            CapabilityState::Unsupported
        };
        self.add_capability(
            "gpu.throttle_reasons",
            "GPU",
            throttle_state,
            if throttle_state == CapabilityState::Supported {
                "Hardware-reported GPU throttle reasons are exposed".to_string()
            } else {
                "Hardware-reported GPU throttle reasons are not exposed".to_string()
            },
            "NVML",
        );
        let (power_state, thermal_state) = {
            let has = |available: fn(&crate::model::snapshot::GpuSample) -> bool| {
                self.snapshot.gpus.iter().any(available)
            };
            (
                if has(|gpu| gpu.power_limits.availability == Availability::Available) {
                    CapabilityState::Supported
                } else {
                    CapabilityState::Unsupported
                },
                if has(|gpu| gpu.thermal_limits.availability == Availability::Available) {
                    CapabilityState::Supported
                } else {
                    CapabilityState::Unsupported
                },
            )
        };
        self.add_capability(
            "gpu.power_limit",
            "GPU",
            power_state,
            if power_state == CapabilityState::Supported {
                "Vendor-reported GPU power limits are exposed".to_string()
            } else {
                "GPU power limits are not exposed".to_string()
            },
            "NVML",
        );
        self.add_capability(
            "gpu.thermal_limit",
            "GPU",
            thermal_state,
            if thermal_state == CapabilityState::Supported {
                "Vendor-reported GPU thermal thresholds are exposed".to_string()
            } else {
                "GPU thermal thresholds are not exposed".to_string()
            },
            "NVML",
        );
        let ecc_state = if self
            .snapshot
            .gpus
            .iter()
            .any(|gpu| gpu.ecc.availability == Availability::Available)
        {
            CapabilityState::Supported
        } else if self
            .snapshot
            .gpus
            .iter()
            .any(|gpu| gpu.ecc.availability == Availability::PermissionRestricted)
        {
            CapabilityState::PermissionRestricted
        } else {
            CapabilityState::Unsupported
        };
        self.add_capability(
            "gpu.ecc",
            "GPU",
            ecc_state,
            if ecc_state == CapabilityState::Supported {
                "Vendor-reported GPU ECC counters are exposed".to_string()
            } else {
                "GPU ECC counters are not exposed".to_string()
            },
            "NVML",
        );
        for gpu in &self.inventory.gpus {
            let pci_parent = format!("pci-{}", gpu.id);
            let parent = if self.ids.contains(&pci_parent) {
                Some(pci_parent)
            } else {
                Some("system".to_string())
            };
            let engine_text = self
                .snapshot
                .gpus
                .iter()
                .find(|sample| sample.id == gpu.id || sample.id == format!("pci:{}", gpu.id))
                .map(|sample| {
                    if sample.engine_utilization.availability == Availability::Available {
                        format!(
                            "encoder {:?}, decoder {:?}",
                            sample.engine_utilization.encoder_percent,
                            sample.engine_utilization.decoder_percent
                        )
                    } else {
                        format!("{:?}", sample.engine_utilization.availability)
                    }
                })
                .unwrap_or_else(|| "not sampled".to_string());
            let throttle_text = self
                .snapshot
                .gpus
                .iter()
                .find(|sample| sample.id == gpu.id || sample.id == format!("pci:{}", gpu.id))
                .map(|sample| {
                    if sample.throttle.availability == Availability::Available {
                        if sample.throttle.throttled {
                            sample
                                .throttle
                                .reasons
                                .iter()
                                .map(|reason| reason.slug())
                                .collect::<Vec<_>>()
                                .join(", ")
                        } else {
                            "none".to_string()
                        }
                    } else {
                        format!("{:?}", sample.throttle.availability)
                    }
                })
                .unwrap_or_else(|| "not sampled".to_string());
            let (power_text, thermal_text, ecc_text) = self
                .snapshot
                .gpus
                .iter()
                .find(|sample| sample.id == gpu.id || sample.id == format!("pci:{}", gpu.id))
                .map(|sample| {
                    (
                        if sample.power_limits.availability == Availability::Available {
                            format!(
                                "enforced {:?} W, configured {:?} W, default {:?} W, range {:?}..{:?} W",
                                sample.power_limits.enforced_watts,
                                sample.power_limits.configured_watts,
                                sample.power_limits.default_watts,
                                sample.power_limits.minimum_watts,
                                sample.power_limits.maximum_watts
                            )
                        } else {
                            format!("{:?}", sample.power_limits.availability)
                        },
                        if sample.thermal_limits.availability == Availability::Available {
                            format!(
                                "slowdown {:?} C, shutdown {:?} C, GPU max {:?} C, memory max {:?} C",
                                sample.thermal_limits.slowdown_c,
                                sample.thermal_limits.shutdown_c,
                                sample.thermal_limits.gpu_max_c,
                                sample.thermal_limits.memory_max_c
                            )
                        } else {
                            format!("{:?}", sample.thermal_limits.availability)
                        },
                        if sample.ecc.availability == Availability::Available {
                            format!(
                                "enabled {:?}, corrected volatile {:?}, uncorrected volatile {:?}, pending retired {:?}",
                                sample.ecc.currently_enabled,
                                sample.ecc.corrected_volatile,
                                sample.ecc.uncorrected_volatile,
                                sample.ecc.pending_retired_pages
                            )
                        } else {
                            format!("{:?}", sample.ecc.availability)
                        },
                    )
                })
                .unwrap_or_else(|| {
                    (
                        "not sampled".to_string(),
                        "not sampled".to_string(),
                        "not sampled".to_string(),
                    )
                });
            self.add_node(TopologyNode {
                id: format!("gpu-{}", gpu.id),
                kind: TopologyKind::Gpu,
                label: gpu.name.clone(),
                parent,
                details: vec![
                    ("vendor".to_string(), gpu.vendor.as_str().to_string()),
                    (
                        "driver".to_string(),
                        gpu.driver
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "driver version".to_string(),
                        gpu.driver_version
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "integrated".to_string(),
                        gpu.integrated
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "dedicated memory".to_string(),
                        gpu.dedicated_memory_bytes
                            .map(|value| format!("{value} bytes"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "PCIe link".to_string(),
                        gpu.pcie_link
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    ("engine utilization".to_string(), engine_text),
                    ("throttle reasons".to_string(), throttle_text),
                    ("power limits".to_string(), power_text),
                    ("thermal limits".to_string(), thermal_text),
                    ("ECC".to_string(), ecc_text),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
        }
    }

    fn add_storage(&mut self) {
        for controller in &self.inventory.storage_controllers {
            self.add_node(TopologyNode {
                id: format!("storage-controller-{}-{}", controller.kind, controller.name),
                kind: TopologyKind::StorageController,
                label: controller
                    .model
                    .clone()
                    .unwrap_or_else(|| format!("Storage controller {}", controller.name)),
                parent: Some("system".to_string()),
                details: vec![
                    ("kind".to_string(), controller.kind.clone()),
                    (
                        "driver".to_string(),
                        controller
                            .driver
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "firmware".to_string(),
                        controller
                            .firmware
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "link speed".to_string(),
                        controller
                            .speed
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: controller.availability,
            });
        }
        for disk in &self.inventory.disks {
            let disk_id = format!("disk-{}", disk.name);
            self.add_node(TopologyNode {
                id: disk_id.clone(),
                kind: TopologyKind::StorageDevice,
                label: disk
                    .model
                    .clone()
                    .unwrap_or_else(|| format!("Block device {}", disk.name)),
                parent: Some("system".to_string()),
                details: vec![
                    ("name".to_string(), disk.name.clone()),
                    ("kind".to_string(), format!("{:?}", disk.kind)),
                    (
                        "transport".to_string(),
                        disk.transport
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "capacity".to_string(),
                        disk.size_bytes
                            .map(|value| format!("{value} bytes"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "logical sector".to_string(),
                        disk.logical_block_size
                            .map(|value| format!("{value} bytes"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "physical sector".to_string(),
                        disk.physical_block_size
                            .map(|value| format!("{value} bytes"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "mount points".to_string(),
                        if disk.mount_points.is_empty() {
                            "none".to_string()
                        } else {
                            disk.mount_points.join(", ")
                        },
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: if disk.size_bytes.is_some() {
                    Availability::Available
                } else {
                    Availability::TemporarilyUnavailable
                },
            });
            for (index, filesystem) in disk.filesystems.iter().enumerate() {
                let state = crate::filesystem_state::FilesystemState::from_capacity(
                    filesystem.total_bytes,
                    filesystem.available_bytes,
                )
                .max(crate::filesystem_state::FilesystemState::from_inodes(
                    filesystem.inodes_total,
                    filesystem.inodes_free,
                ));
                let used = match (filesystem.total_bytes, filesystem.available_bytes) {
                    (Some(total), Some(available)) if total > 0 => Some(
                        total.saturating_sub(available.min(total)) as f64 / total as f64 * 100.0,
                    ),
                    _ => None,
                };
                let inode_used = match (filesystem.inodes_total, filesystem.inodes_free) {
                    (Some(total), Some(free)) if total > 0 => {
                        Some(total.saturating_sub(free.min(total)) as f64 / total as f64 * 100.0)
                    }
                    _ => None,
                };
                self.add_node(TopologyNode {
                    id: format!("filesystem-{}-{index}", disk.name),
                    kind: TopologyKind::Filesystem,
                    label: format!(
                        "{} {}",
                        filesystem.fs_type.as_deref().unwrap_or("filesystem"),
                        crate::report::redact_path(&filesystem.mount_point)
                    ),
                    parent: Some(disk_id.clone()),
                    details: vec![
                        (
                            "mount point".to_string(),
                            crate::report::redact_path(&filesystem.mount_point),
                        ),
                        (
                            "type".to_string(),
                            filesystem
                                .fs_type
                                .clone()
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        (
                            "total".to_string(),
                            filesystem
                                .total_bytes
                                .map(|value| format!("{value} bytes"))
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        (
                            "available".to_string(),
                            filesystem
                                .available_bytes
                                .map(|value| format!("{value} bytes"))
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        (
                            "used".to_string(),
                            used.map(|value| format!("{value:.1} %"))
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        (
                            "inodes used".to_string(),
                            inode_used
                                .map(|value| format!("{value:.1} %"))
                                .unwrap_or_else(|| "unavailable".to_string()),
                        ),
                        ("state".to_string(), format!("{state:?}")),
                    ],
                    sensor_ids: Vec::new(),
                    availability: if state == crate::filesystem_state::FilesystemState::Unknown {
                        Availability::TemporarilyUnavailable
                    } else {
                        Availability::Available
                    },
                });
            }
        }
        self.add_capability(
            "storage.inventory",
            "Storage",
            if self.inventory.disks.is_empty() {
                CapabilityState::NotDetected
            } else {
                CapabilityState::Supported
            },
            format!("{} block device(s)", self.inventory.disks.len()),
            "/sys/class/block",
        );
        let filesystem_count: usize = self
            .inventory
            .disks
            .iter()
            .map(|disk| disk.filesystems.len())
            .sum();
        self.add_capability(
            "filesystem.inventory",
            "Storage",
            if filesystem_count == 0 {
                CapabilityState::NotDetected
            } else {
                CapabilityState::Supported
            },
            format!("{filesystem_count} mounted filesystem row(s)"),
            "/proc/self/mountinfo",
        );
    }

    fn add_network(&mut self) {
        for interface in &self.inventory.network {
            let live = self
                .snapshot
                .networks
                .iter()
                .find(|sample| sample.name == interface.name);
            let utilization = live.and_then(|sample| sample.utilization_percent());
            self.add_node(TopologyNode {
                id: format!("net-{}", interface.name),
                kind: TopologyKind::NetworkAdapter,
                label: interface.name.clone(),
                parent: Some("system".to_string()),
                details: vec![
                    ("type".to_string(), interface.kind.clone()),
                    (
                        "state".to_string(),
                        interface
                            .operational_state
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "speed".to_string(),
                        interface
                            .speed_mbps
                            .map(|speed| format!("{speed} Mbit/s"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "MTU".to_string(),
                        interface
                            .mtu
                            .map(|mtu| mtu.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "virtual".to_string(),
                        interface.virtual_interface.to_string(),
                    ),
                    (
                        "live speed".to_string(),
                        live.and_then(|sample| sample.speed_mbps)
                            .map(|speed| format!("{speed} Mbit/s"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "utilization".to_string(),
                        utilization
                            .map(|value| format!("{value:.1} %"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
        }
        self.add_capability(
            "network.inventory",
            "Network",
            if self.inventory.network.is_empty() {
                CapabilityState::NotDetected
            } else {
                CapabilityState::Supported
            },
            format!("{} network interface(s)", self.inventory.network.len()),
            "/sys/class/net",
        );
    }

    fn add_batteries(&mut self) {
        if self.snapshot.batteries.is_empty() {
            self.add_capability(
                "power.battery",
                "Power",
                CapabilityState::Unsupported,
                "No battery or AC adapter was discovered",
                "/sys/class/power_supply",
            );
            return;
        }
        let ac_online = self
            .snapshot
            .batteries
            .iter()
            .find_map(|battery| battery.ac_online);
        if let Some(online) = ac_online {
            self.add_node(TopologyNode {
                id: "power-ac".to_string(),
                kind: TopologyKind::PowerSupply,
                label: "AC adapter".to_string(),
                parent: Some("system".to_string()),
                details: vec![("online".to_string(), online.to_string())],
                sensor_ids: Vec::new(),
                availability: Availability::Available,
            });
        }
        for battery in &self.snapshot.batteries {
            let id = format!("battery-{}", battery.name);
            self.add_node(TopologyNode {
                id: id.clone(),
                kind: TopologyKind::Battery,
                label: battery.name.clone(),
                parent: Some("system".to_string()),
                details: vec![
                    ("status".to_string(), battery.status.clone()),
                    (
                        "charge".to_string(),
                        battery
                            .capacity_percent
                            .map(|value| format!("{value:.1} %"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "energy now".to_string(),
                        battery
                            .energy_now_wh
                            .map(|value| format!("{value:.2} Wh"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "energy full".to_string(),
                        battery
                            .energy_full_wh
                            .map(|value| format!("{value:.2} Wh"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "design".to_string(),
                        battery
                            .design_wh
                            .map(|value| format!("{value:.2} Wh"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "power".to_string(),
                        battery
                            .power_w
                            .map(|value| format!("{value:.2} W"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "health estimate".to_string(),
                        battery
                            .health_percent_estimate
                            .map(|value| format!("{value:.1} %"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "chemistry".to_string(),
                        battery
                            .chemistry
                            .clone()
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "AC online".to_string(),
                        battery
                            .ac_online
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "time remaining (estimate)".to_string(),
                        battery
                            .time_remaining_s
                            .map(|value| format!("{value:.0} s"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "cycles".to_string(),
                        battery
                            .cycle_count
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: if battery.capacity_percent.is_some() {
                    Availability::Available
                } else {
                    Availability::TemporarilyUnavailable
                },
            });
            if ac_online.is_some() {
                self.add_edge("power-ac".to_string(), id, TopologyRelation::PowerSourceFor);
            }
        }
        self.add_capability(
            "power.battery",
            "Power",
            CapabilityState::Supported,
            format!("{} battery device(s)", self.snapshot.batteries.len()),
            "/sys/class/power_supply",
        );
    }

    fn add_sensor_chips(&mut self) {
        for chip in &self.inventory.sensor_chips {
            let sensor_ids: Vec<String> = self
                .snapshot
                .sensors
                .iter()
                .filter(|sensor| &sensor.chip == chip)
                .map(|sensor| sensor.id.clone())
                .collect();
            let limit_summary = self
                .snapshot
                .sensor_limits
                .iter()
                .filter(|limit| {
                    sensor_ids.iter().any(|id| {
                        id == &limit.sensor_id || id.starts_with(&format!("{}#", limit.sensor_id))
                    })
                })
                .take(12)
                .map(|limit| {
                    format!(
                        "{} {} {}",
                        limit.label,
                        limit.kind.slug(),
                        limit
                            .value
                            .map(|value| format!("{value:.1} C"))
                            .unwrap_or_else(|| "unavailable".to_string())
                    )
                })
                .collect::<Vec<_>>();
            self.add_node(TopologyNode {
                id: format!("sensor-chip-{chip}"),
                kind: TopologyKind::SensorChip,
                label: chip.clone(),
                parent: Some("system".to_string()),
                details: vec![
                    ("sensors".to_string(), sensor_ids.len().to_string()),
                    (
                        "reported limits".to_string(),
                        if limit_summary.is_empty() {
                            "none".to_string()
                        } else {
                            limit_summary.join("; ")
                        },
                    ),
                ],
                sensor_ids,
                availability: Availability::Available,
            });
        }
        self.add_capability(
            "sensors.inventory",
            "Sensors",
            if self.inventory.sensor_chips.is_empty() {
                CapabilityState::NotDetected
            } else {
                CapabilityState::Supported
            },
            format!("{} sensor chip(s)", self.inventory.sensor_chips.len()),
            "/sys/class/hwmon",
        );
        self.add_capability(
            "memory.pressure",
            "Memory",
            if self.snapshot.memory.pressure_some_avg10.is_some() {
                CapabilityState::Supported
            } else {
                CapabilityState::Unsupported
            },
            if self.snapshot.memory.pressure_some_avg10.is_some() {
                "PSI memory pressure is available"
            } else {
                "PSI memory pressure is not available"
            },
            "/proc/pressure/memory",
        );
    }

    fn add_cooling_devices(&mut self) {
        for device in self.snapshot.cooling_devices.iter().take(64) {
            self.add_node(TopologyNode {
                id: format!("cooling-{}", device.name),
                kind: TopologyKind::CoolingDevice,
                label: if device.kind.is_empty() {
                    device.name.clone()
                } else {
                    format!("{} {}", device.kind, device.name)
                },
                parent: Some("system".to_string()),
                details: vec![
                    (
                        "maximum state".to_string(),
                        device
                            .max_state
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "current state".to_string(),
                        device
                            .current_state
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                    (
                        "utilization".to_string(),
                        device
                            .utilization_percent()
                            .map(|value| format!("{value:.1} %"))
                            .unwrap_or_else(|| "unavailable".to_string()),
                    ),
                ],
                sensor_ids: Vec::new(),
                availability: device.availability,
            });
        }
        let state = if self.snapshot.cooling_devices.is_empty() {
            CapabilityState::NotDetected
        } else if self
            .snapshot
            .cooling_devices
            .iter()
            .any(|device| device.availability == Availability::PermissionRestricted)
        {
            CapabilityState::PermissionRestricted
        } else if self
            .snapshot
            .cooling_devices
            .iter()
            .any(|device| device.availability == Availability::Available)
        {
            CapabilityState::Supported
        } else {
            CapabilityState::TemporarilyUnavailable
        };
        self.add_capability(
            "thermal.cooling",
            "Thermal",
            state,
            format!(
                "{} cooling device(s), read-only state",
                self.snapshot.cooling_devices.len()
            ),
            "/sys/class/thermal/cooling_device*",
        );
    }

    fn add_collector_capabilities(&mut self) {
        for error in &self.inventory.errors {
            self.add_capability(
                &format!("collector.{}", error.collector),
                "Collector",
                CapabilityState::TemporarilyUnavailable,
                error.message.clone(),
                "inventory collector",
            );
        }
        self.add_capability(
            "benchmark.engine",
            "Benchmark",
            CapabilityState::Supported,
            "Bounded CPU, memory, storage, compression and optional GPU workloads",
            "src/benchmark.rs",
        );
        self.add_capability(
            "investigation.engine",
            "Investigation",
            CapabilityState::Supported,
            "Anomaly, incident, correlation, replay and evidence workflows",
            "src/investigation.rs",
        );
        self.add_capability(
            "assistant.local_runtime",
            "Assistant",
            CapabilityState::Unsupported,
            "No local model runtime or weights are bundled; an owner model/distribution decision is required",
            "src/assistant.rs",
        );
    }
}

fn pci_kind(device: &PciDevice) -> TopologyKind {
    let class = device.class_name.to_ascii_lowercase();
    if class.contains("bridge") {
        TopologyKind::PciBridge
    } else if class.contains("audio") {
        TopologyKind::AudioDevice
    } else {
        TopologyKind::PciDevice
    }
}

fn frequency_pair(min: Option<f64>, max: Option<f64>) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!("{min:.0} .. {max:.0} Hz"),
        (Some(min), None) => format!("min {min:.0} Hz"),
        (None, Some(max)) => format!("max {max:.0} Hz"),
        (None, None) => "unavailable".to_string(),
    }
}

fn pci_link(speed: Option<&str>, width: Option<u32>) -> String {
    match (speed, width) {
        (Some(speed), Some(width)) => format!("{speed} x{width}"),
        (Some(speed), None) => speed.to_string(),
        (None, Some(width)) => format!("x{width}"),
        (None, None) => "unavailable".to_string(),
    }
}

fn capability_from_availability(availability: Availability) -> CapabilityState {
    match availability {
        Availability::Available => CapabilityState::Supported,
        Availability::PermissionRestricted => CapabilityState::PermissionRestricted,
        Availability::Stale => CapabilityState::Stale,
        Availability::TemporarilyUnavailable => CapabilityState::TemporarilyUnavailable,
        Availability::Unsupported
        | Availability::DeviceDisconnected
        | Availability::InvalidReading
        | Availability::NotSampled
        | Availability::Disabled => CapabilityState::Unsupported,
    }
}

fn bounded(text: &str) -> String {
    let single_line: String = text
        .chars()
        .filter(|character| !character.is_control() || *character == ' ')
        .collect();
    if single_line.chars().count() <= MAX_TOPOLOGY_DETAIL_CHARS {
        single_line
    } else {
        let mut value: String = single_line
            .chars()
            .take(MAX_TOPOLOGY_DETAIL_CHARS)
            .collect();
        value.push('…');
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::devices::{MemoryDevice, UsbDevice};
    use crate::model::snapshot::{
        CacheInfo, CpuCoreTopology, CpuPackageTopology, CpuTopology, DiskInfo, DiskKind,
        FilesystemInfo, GpuInfo, GpuVendor, NetInfo, OsInfo,
    };

    fn inventory() -> Inventory {
        Inventory {
            cpu: crate::model::snapshot::CpuInfo {
                model_name: Some("Fixture CPU".to_string()),
                architecture: "x86_64".to_string(),
                physical_packages: 1,
                physical_cores: 2,
                logical_processors: 4,
                caches: vec![CacheInfo {
                    level: 3,
                    kind: "Unified".to_string(),
                    size_bytes: Some(32 * 1024 * 1024),
                    shared_cpu_list: Some("0-3".to_string()),
                }],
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
                    offline_cpus: Vec::new(),
                },
                ..crate::model::snapshot::CpuInfo::default()
            },
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            memory_devices: crate::model::devices::DmiMemoryInventory {
                devices: vec![MemoryDevice {
                    slot: Some("DIMM0".to_string()),
                    bank_locator: Some("BANK0".to_string()),
                    part_number: Some("FIXTURE-PART".to_string()),
                    size_bytes: Some(8 * 1024 * 1024 * 1024),
                    memory_type: Some("DDR5".to_string()),
                    configured_speed_mt_s: Some(5600),
                    availability: Availability::Available,
                    ..MemoryDevice::default()
                }],
                availability: Availability::Available,
            },
            pci_devices: vec![
                PciDevice {
                    address: "0000:00:00.0".to_string(),
                    class_name: "PCI bridge".to_string(),
                    ..PciDevice::default()
                },
                PciDevice {
                    address: "0000:01:00.0".to_string(),
                    parent: Some("0000:00:00.0".to_string()),
                    class_name: "VGA compatible controller".to_string(),
                    ..PciDevice::default()
                },
            ],
            usb_devices: vec![
                UsbDevice {
                    topology: "usb1".to_string(),
                    is_hub: true,
                    class_name: "Root Hub".to_string(),
                    ..UsbDevice::default()
                },
                UsbDevice {
                    topology: "1-1".to_string(),
                    parent: Some("usb1".to_string()),
                    product: Some("Keyboard".to_string()),
                    class_name: "Human Interface Device".to_string(),
                    ..UsbDevice::default()
                },
            ],
            gpus: vec![GpuInfo {
                id: "0000:01:00.0".to_string(),
                name: "Fixture GPU".to_string(),
                vendor: GpuVendor::Amd,
                ..GpuInfo::default()
            }],
            disks: vec![DiskInfo {
                name: "nvme0n1".to_string(),
                kind: DiskKind::Physical,
                model: Some("Fixture NVMe".to_string()),
                vendor: None,
                firmware: None,
                size_bytes: Some(512 * 1024 * 1024 * 1024),
                transport: Some("nvme".to_string()),
                logical_block_size: Some(512),
                physical_block_size: Some(4096),
                rotational: Some(false),
                read_only: Some(false),
                removable: Some(false),
                mount_points: Vec::new(),
                filesystems: Vec::new(),
            }],
            network: vec![NetInfo {
                name: "eth0".to_string(),
                kind: "ethernet".to_string(),
                virtual_interface: false,
                operational_state: Some("up".to_string()),
                speed_mbps: Some(1000),
                mtu: Some(1500),
            }],
            os: OsInfo {
                name: Some("Fixture Linux".to_string()),
                kernel: Some("7.0.0".to_string()),
                ..OsInfo::default()
            },
            sensor_chips: vec!["coretemp".to_string()],
            ..Inventory::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            sampled_at_ms: 5_000,
            gpu_fresh: true,
            batteries: vec![crate::model::snapshot::BatterySample {
                name: "BAT0".to_string(),
                status: "Discharging".to_string(),
                capacity_percent: Some(70.0),
                ac_online: Some(false),
                ..crate::model::snapshot::BatterySample::default()
            }],
            sensors: vec![crate::model::snapshot::SensorReading {
                id: "coretemp:Package".to_string(),
                chip: "coretemp".to_string(),
                device: None,
                label: "Package".to_string(),
                category: crate::model::snapshot::SensorCategory::Temperature,
                unit: crate::model::Unit::Celsius,
                availability: Availability::Available,
                value: Some(55.0),
                source: "fixture".to_string(),
                timestamp_ms: 5_000,
            }],
            memory: crate::model::snapshot::MemorySample {
                pressure_some_avg10: Some(1.0),
                numa_nodes: vec![crate::model::snapshot::NumaMemory {
                    node: 0,
                    total_bytes: 16,
                    free_bytes: 8,
                    distance: vec![10, 21],
                    cpulist: Some("0-3".to_string()),
                }],
                ..crate::model::snapshot::MemorySample::default()
            },
            ..Snapshot::default()
        }
    }

    #[test]
    fn builds_cpu_package_core_and_logical_hierarchy() {
        let topology = build(&inventory(), &snapshot());
        assert!(topology.node("cpu-package-0").is_some());
        assert!(topology.node("cpu-core-0-0").is_some());
        assert!(topology.node("cpu-logical-0").is_some());
        assert_eq!(
            topology.node("cpu-logical-0").unwrap().parent.as_deref(),
            Some("cpu-core-0-0")
        );
        assert!(
            topology
                .edges
                .iter()
                .any(|edge| edge.relation == TopologyRelation::SharedCache)
        );
    }

    #[test]
    fn cpu_frequency_capabilities_are_reported_separately() {
        let mut inventory = inventory();
        inventory.cpu.energy_performance_preference = Some("balance_power".to_string());
        inventory.cpu.energy_performance_available_preferences =
            vec!["balance_power".to_string(), "performance".to_string()];
        inventory.cpu.hardware_min_frequency_hz = Some(800_000_000.0);
        inventory.cpu.hardware_max_frequency_hz = Some(5_000_000_000.0);
        inventory.cpu.scaling_min_frequency_hz = Some(1_200_000_000.0);
        inventory.cpu.scaling_max_frequency_hz = Some(4_000_000_000.0);
        inventory.cpu.base_frequency_hz = Some(3_000_000_000.0);
        inventory.cpu.available_frequencies_hz =
            vec![4_000_000_000.0, 3_000_000_000.0, 2_000_000_000.0];
        let topology = build(&inventory, &snapshot());
        let cpu = topology.node("cpu").unwrap();
        assert!(
            cpu.details
                .iter()
                .any(|(key, value)| key == "energy performance preference"
                    && value == "balance_power")
        );
        assert!(
            cpu.details
                .iter()
                .any(|(key, value)| key == "hardware frequency limits"
                    && value.contains("5000000000"))
        );
        assert!(
            cpu.details
                .iter()
                .any(|(key, value)| key == "configured scaling limits"
                    && value.contains("4000000000"))
        );
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "cpu.frequency_limits"
                && capability.state == CapabilityState::Supported
        }));
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "cpu.energy_performance"
                && capability.state == CapabilityState::Supported
        }));
    }

    #[test]
    fn preserves_pci_and_usb_parents() {
        let mut inventory = inventory();
        inventory.pci_devices[1].aer = crate::model::devices::PciAerCounters {
            correctable: [("RxErr".to_string(), 2)].into_iter().collect(),
            availability: Availability::Available,
            ..crate::model::devices::PciAerCounters::default()
        };
        let topology = build(&inventory, &snapshot());
        assert_eq!(
            topology.node("pci-0000:01:00.0").unwrap().parent.as_deref(),
            Some("pci-0000:00:00.0")
        );
        assert_eq!(
            topology.node("usb-1-1").unwrap().parent.as_deref(),
            Some("usb-usb1")
        );
        assert_eq!(
            topology.node("gpu-0000:01:00.0").unwrap().parent.as_deref(),
            Some("pci-0000:01:00.0")
        );
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "pcie.aer" && capability.state == CapabilityState::Supported
        }));
        assert!(
            topology
                .node("pci-0000:01:00.0")
                .unwrap()
                .details
                .iter()
                .any(|(key, value)| key == "AER counters" && value.contains("correctable 2"))
        );
    }

    #[test]
    fn missing_relationships_are_not_invented() {
        let mut inventory = inventory();
        inventory.pci_devices[1].parent = None;
        inventory.gpus[0].id = "gpu-without-pci-address".to_string();
        let topology = build(&inventory, &snapshot());
        assert_eq!(
            topology.node("pci-0000:01:00.0").unwrap().parent.as_deref(),
            Some("system")
        );
        assert_eq!(
            topology
                .node("gpu-gpu-without-pci-address")
                .unwrap()
                .parent
                .as_deref(),
            Some("system")
        );
    }

    #[test]
    fn gpu_engine_utilization_capability_is_explicit() {
        let mut snapshot = snapshot();
        snapshot.gpu_fresh = true;
        snapshot.gpus = vec![crate::model::snapshot::GpuSample {
            id: "0000:01:00.0".to_string(),
            engine_utilization: crate::model::snapshot::GpuEngineUtilization::from_values(
                Some(12),
                Some(4),
                "nvml",
            ),
            throttle: crate::model::snapshot::GpuThrottleState::from_reported(
                vec![crate::model::snapshot::GpuThrottleReason::SoftwareThermal],
                0,
                true,
                "nvml",
            ),
            power_limits: crate::model::snapshot::GpuPowerLimits {
                enforced_watts: Some(200.0),
                configured_watts: Some(180.0),
                default_watts: Some(250.0),
                minimum_watts: Some(100.0),
                maximum_watts: Some(300.0),
                availability: Availability::Available,
                source: "nvml".to_string(),
            },
            thermal_limits: crate::model::snapshot::GpuThermalLimits {
                slowdown_c: Some(90.0),
                shutdown_c: Some(100.0),
                gpu_max_c: Some(95.0),
                memory_max_c: Some(105.0),
                availability: Availability::Available,
                source: "nvml".to_string(),
            },
            ecc: crate::model::snapshot::GpuEccState::from_reported(
                Some(true),
                Some(false),
                Some(1),
                Some(0),
                Some(3),
                Some(0),
                Some(false),
                "nvml",
            ),
            source: "nvml".to_string(),
            ..crate::model::snapshot::GpuSample::default()
        }];
        let topology = build(&inventory(), &snapshot);
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "gpu.engine_utilization"
                && capability.state == CapabilityState::Supported
        }));
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "gpu.throttle_reasons"
                && capability.state == CapabilityState::Supported
        }));
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "gpu.power_limit" && capability.state == CapabilityState::Supported
        }));
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "gpu.thermal_limit" && capability.state == CapabilityState::Supported
        }));
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "gpu.ecc" && capability.state == CapabilityState::Supported
        }));
        let gpu = topology.node("gpu-0000:01:00.0").unwrap();
        assert!(
            gpu.details
                .iter()
                .any(|(key, value)| key == "engine utilization" && value.contains("encoder"))
        );
        assert!(gpu
            .details
            .iter()
            .any(|(key, value)| key == "throttle reasons"
                && value.contains("software_thermal")));
        assert!(
            gpu.details
                .iter()
                .any(|(key, value)| key == "power limits" && value.contains("180"))
        );
        assert!(
            gpu.details
                .iter()
                .any(|(key, value)| key == "thermal limits" && value.contains("90"))
        );
        assert!(
            gpu.details
                .iter()
                .any(|(key, value)| key == "ECC" && value.contains("corrected volatile"))
        );
    }

    #[test]
    fn numa_and_memory_modules_come_from_reported_data() {
        let mut snapshot = snapshot();
        snapshot.memory.edac = vec![crate::model::snapshot::MemoryErrorSample {
            controller: "mc0".to_string(),
            dimm: Some("dimm0".to_string()),
            label: Some("DIMM_A1".to_string()),
            location: Some("ChannelA-DIMM0".to_string()),
            memory_type: Some("DDR4".to_string()),
            corrected_errors: Some(0),
            uncorrected_errors: Some(0),
            availability: Availability::Available,
            source: "fixture".to_string(),
        }];
        snapshot.memory.swap_total_bytes = 100;
        snapshot.memory.swap_devices = vec![crate::model::snapshot::SwapDeviceSample {
            name: "/swapfile".to_string(),
            kind: crate::model::snapshot::SwapKind::File,
            size_bytes: 100,
            used_bytes: 10,
            priority: 0,
            availability: Availability::Available,
            source: "/proc/swaps".to_string(),
        }];
        let topology = build(&inventory(), &snapshot);
        let numa = topology.node("numa-0").unwrap();
        assert!(
            numa.details
                .iter()
                .any(|(key, value)| key == "distance" && value.contains("1:21"))
        );
        assert!(
            numa.details
                .iter()
                .any(|(key, value)| key == "cpulist" && value == "0-3")
        );
        assert!(
            topology
                .edges
                .iter()
                .any(|edge| edge.relation == TopologyRelation::MemberOfNuma
                    && edge.from == "cpu-logical-0"
                    && edge.to == "numa-0")
        );
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "numa.topology" && capability.state == CapabilityState::Supported
        }));
        assert!(topology.node("memory-module-0").is_some());
        assert_eq!(
            topology.node("memory-module-0").unwrap().availability,
            Availability::Available
        );
        assert!(
            topology
                .node("memory-module-0")
                .unwrap()
                .details
                .iter()
                .any(|(key, value)| key == "bank locator" && value == "BANK0")
        );
        assert!(
            topology
                .node("memory-module-0")
                .unwrap()
                .details
                .iter()
                .any(|(key, value)| key == "part number" && value == "FIXTURE-PART")
        );
        assert!(topology.node("edac-mc0-dimm0").is_some());
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "memory.ecc" && capability.state == CapabilityState::Supported
        }));
        assert!(
            topology
                .nodes
                .iter()
                .any(|node| node.kind == TopologyKind::SwapDevice)
        );
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "memory.swap" && capability.state == CapabilityState::Supported
        }));
    }

    #[test]
    fn filesystem_nodes_are_children_of_disks_and_redact_paths() {
        let mut inventory = inventory();
        inventory.disks[0].mount_points = vec!["/home/someone".to_string()];
        inventory.disks[0].filesystems = vec![FilesystemInfo {
            mount_point: "/home/someone".to_string(),
            fs_type: Some("ext4".to_string()),
            total_bytes: Some(100),
            available_bytes: Some(2),
            inodes_total: Some(100),
            inodes_free: Some(1),
        }];
        let topology = build(&inventory, &snapshot());
        let filesystem = topology.node("filesystem-nvme0n1-0").unwrap();
        assert_eq!(filesystem.parent.as_deref(), Some("disk-nvme0n1"));
        assert!(!filesystem.label.contains("someone"));
        assert!(
            filesystem
                .details
                .iter()
                .any(|(key, value)| key == "state" && value == "Critical")
        );
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "filesystem.inventory"
                && capability.state == CapabilityState::Supported
        }));
    }

    #[test]
    fn battery_and_sensor_capabilities_are_explicit() {
        let mut snapshot = snapshot();
        snapshot.batteries[0].chemistry = Some("Li-ion".to_string());
        snapshot.gpu_nvml_status = Some("unavailable (library not loaded)".to_string());
        snapshot.cooling_devices = vec![crate::model::snapshot::CoolingDeviceSample {
            name: "cooling_device0".to_string(),
            kind: "Processor".to_string(),
            max_state: Some(10),
            current_state: Some(3),
            availability: Availability::Available,
            source: "fixture".to_string(),
        }];
        snapshot.sensor_limits = vec![crate::model::snapshot::SensorLimit {
            sensor_id: "coretemp:Package".to_string(),
            chip: "coretemp".to_string(),
            label: "Package".to_string(),
            kind: crate::model::snapshot::SensorLimitKind::Critical,
            unit: crate::model::Unit::Celsius,
            value: Some(100.0),
            availability: Availability::Available,
            source: "fixture".to_string(),
            timestamp_ms: 5_000,
        }];
        let topology = build(&inventory(), &snapshot);
        assert!(topology.node("battery-BAT0").is_some());
        assert!(
            topology
                .capabilities
                .iter()
                .any(|capability| capability.id == "power.battery"
                    && capability.state == CapabilityState::Supported)
        );
        assert!(
            topology
                .capabilities
                .iter()
                .any(|capability| capability.id == "sensors.inventory")
        );
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "gpu.nvml" && capability.state == CapabilityState::Unsupported
        }));
        assert!(
            topology
                .node("battery-BAT0")
                .unwrap()
                .details
                .iter()
                .any(|(key, value)| key == "chemistry" && value == "Li-ion")
        );
        assert!(
            topology
                .node("sensor-chip-coretemp")
                .unwrap()
                .details
                .iter()
                .any(|(key, value)| key == "reported limits" && value.contains("critical"))
        );
        assert!(topology.node("cooling-cooling_device0").is_some());
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "thermal.cooling" && capability.state == CapabilityState::Supported
        }));
    }

    #[test]
    fn local_ai_runtime_is_an_explicit_capability() {
        let topology = build(&inventory(), &snapshot());
        let capability = topology
            .capabilities
            .iter()
            .find(|capability| capability.id == "assistant.local_runtime")
            .expect("local assistant capability");
        assert_eq!(capability.state, CapabilityState::Unsupported);
        assert!(capability.detail.contains("owner"));
    }

    #[test]
    fn absent_battery_is_unsupported_not_zero() {
        let topology = build(&inventory(), &Snapshot::default());
        assert!(topology.node("battery-BAT0").is_none());
        assert!(topology.capabilities.iter().any(|capability| {
            capability.id == "power.battery" && capability.state == CapabilityState::Unsupported
        }));
    }

    #[test]
    fn search_is_case_insensitive_and_bounded() {
        let topology = build(&inventory(), &snapshot());
        assert!(topology.search("fixture gpu").len() == 1);
        assert!(topology.search("NUMA").iter().all(|node| {
            node.kind == TopologyKind::NumaNode
                || node.label.to_ascii_lowercase().contains("numa")
                || node
                    .details
                    .iter()
                    .any(|(key, _)| key.to_ascii_lowercase().contains("numa"))
        }));
    }

    #[test]
    fn topology_document_round_trips_through_json() {
        let topology = build(&inventory(), &snapshot());
        let json = topology.to_json().unwrap();
        let restored: HardwareTopology = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, topology);
    }
}
