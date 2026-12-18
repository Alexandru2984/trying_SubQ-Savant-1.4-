# Hardware topology and capabilities

`src/topology.rs` builds a bounded graph from the existing `Inventory` and
coherent `Snapshot`. It does not read `/proc` or `/sys` itself.

## Sources and relationships

| Layer | Source |
| --- | --- |
| CPU packages, cores, siblings, NUMA ids | `CpuTopology` from sysfs |
| Cache grouping | `CacheInfo.shared_cpu_list` |
| NUMA memory sizes | `MemorySample.numa_nodes` |
| Memory modules | SMBIOS/DMI memory-device inventory |
| PCI/PCIe parents | `PciDevice.parent` from sysfs |
| USB parents | `UsbDevice.parent` topology names |
| GPUs | DRM inventory, joined to a PCI node only when the GPU id is the PCI address |
| Storage | block-device and storage-controller inventory |
| Network | interface inventory |
| Battery/AC | power-supply telemetry |
| Sensors | hwmon chip inventory plus stable sensor ids |

Missing mappings are omitted. The builder never assigns a disk to a controller,
an interface to a PCI function, a memory module to a channel or a core to a
package merely from counts.

## Capability matrix

Each capability has an identifier, subsystem, explicit state, detail and source.
States are `Supported`, `TemporarilyUnavailable`, `Unsupported`,
`PermissionRestricted`, `NotDetected`, `Stale` or `Estimated`. A missing battery,
GPU, sensor chip or collector is reported as such, never as a zero reading.

## Workspace

The GPUI Topology page provides:

- searchable, expandable tree;
- kind filters (CPU, memory, PCI, USB, GPU, storage, network, battery, sensors);
- detail panel with reported attributes, sensor associations and cross-links;
- capability matrix;
- health profile panel with an explicit refresh action;
- bounded JSON export to the configured export directory.

Tree collapse and selection are transient UI state. The graph is capped at 4096
nodes, detail text at 256 characters and exported sensor lists are bounded.

## Tests

Fixtures cover CPU package/core/logical hierarchy, cache sharing, NUMA and
memory modules, PCI and USB parent preservation, GPU-to-PCI joining only when
the identifier matches, absent battery capability, search semantics and JSON
round-tripping.
