# Collectors and metric definitions

Every collector is read-only. Values are stored in canonical base units and formatted only at
the presentation layer. A missing reading becomes an availability state, never a zero.

## CPU

| Property | Detail |
| --- | --- |
| Interfaces | `/proc/stat`, `/proc/cpuinfo`, `/proc/loadavg`, `/sys/devices/system/cpu/*` |
| Inventory | vendor, model, family/model/stepping, microcode, topology, caches, NUMA nodes, flags, frequency driver/governor, energy-performance preference/choices, advertised/configured/base frequency limits |
| Topology | sysfs `topology/physical_package_id`, `core_id`; logical processors counted from `/proc/cpuinfo` |
| Core classes | Only when the kernel exposes `cpu_core`/`cpu_atom` PMUs; never inferred from numbering |
| Permissions | World-readable on standard Linux |

Utilization is computed from cumulative jiffies (`USER_HZ = 100`, documented for mainstream
architectures). Guest time is subtracted from `user` and `guest_nice` from `nice`, because Linux
already includes them there. The first sample, counter resets and zero-length intervals yield
`None` (not sampled / invalid) instead of a fabricated percentage.

Per-processor frequency is read from `cpufreq/scaling_cur_freq` (falling back to
`cpuinfo_cur_freq`) and converted from kHz to Hz. The average is explicitly labeled as the
operating system's reported/requested frequency, not an effective measured clock.

The following cpufreq values are kept separate and never substituted for one another:

- advertised/hardware limits: `cpuinfo_min_freq`, `cpuinfo_max_freq`;
- configured policy limits: `scaling_min_freq`, `scaling_max_freq`;
- base frequency: `base_frequency`;
- available steps: `scaling_available_frequencies`;
- energy-performance preference and the preferences the driver reports as available.

Missing or malformed values remain unavailable; they are never stored as zero.

| Metric ID | Kind | Unit | Notes |
| --- | --- | --- | --- |
| `cpu.usage.total` | derived rate | % | Busy = total − idle − iowait |
| `cpu.usage.user` | derived rate | % | Includes nice, excludes guest |
| `cpu.usage.system` | derived rate | % | Includes steal |
| `cpu.usage.idle` | derived rate | % | |
| `cpu.usage.iowait` | derived rate | % | |
| `cpu.usage.irq` | derived rate | % | IRQ + softirq |
| `cpu.frequency.average` | instantaneous | Hz | Mean of per-logical-processor reported frequencies |
| `cpu.core.N.usage` | derived rate | % | Per logical processor |
| `cpu.core.N.frequency` | instantaneous | Hz | Per logical processor |
| `cpu.load.1` | instantaneous | load | `/proc/loadavg` |

Context-switch and interrupt rates are derived from the cumulative `ctxt` and `intr` counters.

### CPU topology, idle, throttling and security

| Source | Data | Semantics |
| --- | --- | --- |
| `/sys/devices/system/cpu/cpuN/topology/*` | package, core, sibling threads | Static topology; offline CPUs are listed separately |
| `cpuN/nodeN` | NUMA node | Per core, never inferred from numbering |
| `cpu_core/cpus`, `cpu_atom/cpus` | core class | Only when the kernel exposes separate PMUs |
| `cpuN/cpuidle/stateM/*` | name, description, exit latency, target residency, time, usage | `time` is cumulative microseconds; residency percentage is a delta over monotonic elapsed time, averaged over processors with valid deltas |
| `cpuN/thermal_throttle/*` | core/package throttle counts | Cumulative counters; deltas per interval. Absence is unsupported |
| `vulnerabilities/*` | Kernel status strings | Preserved verbatim and classified for presentation only |
| `/sys/class/thermal/thermal_zone*/trip_point_*` | trip type and temperature | Device-reported limits, not recommendations |

A lower clock frequency alone is never interpreted as thermal throttling. Idle states and
mitigations are never enabled, disabled or modified. Idle-state, throttle and powercap
diagnostics are collected every fifth sampling tick by default; between collections their last
values are kept for display but flagged not fresh and excluded from new metric records.

## Memory

| Property | Detail |
| --- | --- |
| Interfaces | `/proc/meminfo`, `/proc/vmstat`, `/proc/pressure/memory`, `/sys/devices/system/edac/mc` |
| Permissions | Mostly world-readable; EDAC counters may be restricted |

`MemAvailable` is used as the kernel's estimate of memory available for new work; it is never
replaced by `MemFree`. Used memory is `MemTotal − MemAvailable`. Cached memory is
`Cached + SReclaimable − Shmem` (saturating). Swap activity converts `pswpin`/`pswpout` pages
using the real kernel page size obtained from `sysconf(_SC_PAGESIZE)`.

EDAC memory-controller and DIMM rows are read separately from
`/sys/devices/system/edac/mc`. Controller and DIMM counters overlap and are
never summed into a total. Missing EDAC is reported as unsupported or
unavailable, not as zero errors. Corrected errors raise attention; uncorrected
errors are treated as critical hardware-reported evidence. Labels, locations and
memory types are preserved verbatim when present.

NUMA node memory comes from `/sys/devices/system/node/node*/meminfo`; both the
real `Node N MemTotal` form and plain `MemTotal` keys are handled. The relative
distance matrix (`distance`) and CPU list (`cpulist`) are read when present.
Distances are kernel topology values, not measured latency. Missing or malformed
values stay unavailable, and Topology links listed logical CPUs back to their
NUMA node without inferring missing relationships.

`/proc/swaps` provides active swap areas with type, size, used space and priority.
Sizes are kernel KiB and are converted to bytes. Partition, file and zram areas are
kept separately; aggregate swap counters are not replaced by a sum of device rows.
Malformed lines are skipped and per-device paths are redacted in shared text.



| Metric ID | Kind | Unit |
| --- | --- | --- |
| `memory.total` | instantaneous | B |
| `memory.available` | instantaneous | B |
| `memory.used` | instantaneous | B |
| `memory.cached` | instantaneous | B |
| `memory.swap.used` | instantaneous | B |
| `memory.pressure.some` | instantaneous | % (PSI avg10) |
| `memory.anonymous`, `memory.slab` | instantaneous | B |
| `memory.hugepages` | instantaneous | count / B |
| `memory.faults` | derived rate | faults/s |
| `memory.zram`, `memory.numa` | instantaneous | bytes per device/node |
| `memory.edac.<controller>[.<dimm>].corrected/uncorrected` | cumulative | count |

## Storage

| Property | Detail |
| --- | --- |
| Inventory | `/sys/class/block/*`, `/proc/mounts`, mounted-space enumeration |
| Activity | `/proc/diskstats` |
| Permissions | Mostly world-readable; some devices may be restricted |

`/proc/diskstats` sector counters are always in **512-byte units**, independent of the device's
logical or physical sector size; HardwareScope never substitutes the drive sector size.

Rates use monotonic intervals. Counter resets produce unavailable derived fields while
instantaneous queue depth and lifetime totals remain valid. Utilization is
`Δ(time_io) / wall_time`, clamped to 100 % because multiple in-flight requests can make
`time_io` exceed wall time. Average latency is
`Δ(time reading + time writing) / Δ(completed requests)`, the time each request took including
its wait in the queue.

Partitions, device-mapper, MD and loop devices are inventoried but excluded from the activity
list, so the same I/O is not counted at several layers.

Mounted filesystem rows carry total/available capacity, inode total/free counts from
`statvfs` and filesystem type. Capacity states use explicit screening thresholds (80 %
attention, 90 % degraded, 97 % critical) for both byte and inode exhaustion; these are not
hardware limits. Successive inventories emit mount appearance/disappearance, filesystem-type and
capacity-state changes into the incident timeline. Personal mount paths are redacted in event
text and hashed for stable component identity. Duplicate mount rows are never summed.

| Metric ID | Kind | Unit | Notes |
| --- | --- | --- | --- |
| `disk.NAME.read` | derived rate | B/s | Host-issued reads, 512-byte sector accounting |
| `disk.NAME.write` | derived rate | B/s | Host-issued writes |
| `disk.NAME.utilization` | derived rate | % | Clamped to 100 |

These are **host** I/O counters. They do not measure internal NAND writes. SMART lifetime host
counters are a separate category available through the manual health query.

## Network

| Property | Detail |
| --- | --- |
| Interfaces | `/sys/class/net/*` |
| Counters | `/proc/net/dev` |
| Privacy | MAC addresses, IP addresses and Wi-Fi names are never read |

Throughput is derived from byte/packet counter deltas. Aggregates include only physical,
non-loopback interfaces, so bridged, container and VPN traffic is not double counted. Counter
resets and zero intervals yield unavailable rates. Negotiated speed comes from
`/sys/class/net/<name>/speed`; drivers report `-1` for a down or unknown link, which stays
unavailable. Utilization is the busiest direction divided by speed, clamped to 100 %; receive
and transmit are never added together as if the link were half-duplex.

On inventory refresh, operational state, negotiated speed and MTU are compared with the
previous inventory. Appearance, disappearance, link-state, speed and MTU changes become
deterministic incident events with kernel-reported provenance. Interface names are bounded;
no addresses, packet contents or external scans are involved.

| Metric ID | Kind | Unit |
| --- | --- | --- |
| `network.NAME.rx` | derived rate | B/s |
| `network.NAME.tx` | derived rate | B/s |

## Sensors (hwmon and thermal)

| Property | Detail |
| --- | --- |
| Interfaces | `/sys/class/hwmon/hwmon*/`, `/sys/class/thermal/thermal_zone*/` |
| Identity | chip name + device-topology discriminator + category + label (+ occurrence suffix); hwmon numbers are never used |
| Permissions | Usually world-readable; restricted attributes are marked `permission_restricted` |

| Attribute | Normalization | Unit | Plausibility range |
| --- | --- | --- | --- |
| `tempN_input` | ÷ 1000 | °C | −100 … 250 |
| `fanN_input` | unchanged | RPM | 0 … 100 000 |
| `inN_input` | ÷ 1000 | V | −100 … 100 |
| `currN_input` | ÷ 1000 | A | −1000 … 1000 |
| `powerN_input` / `powerN_average` | ÷ 1 000 000 | W | −1000 … 1000 |
| `energyN_input` | ÷ 1 000 000 | J | 0 … 10¹⁵ |
| `freqN_input` | unchanged | Hz | 0 … 100 GHz |
| `humidityN_input` | ÷ 1000 | % | 0 … 100 |
| `gpu_busy_percent`, `mem_busy_percent` | unchanged | % | 0 … 100 |

Negative temperatures and voltages are valid and preserved. Values outside the ranges above are
marked `invalid_reading`; they are never clamped or replaced. Averages are preferred over
instantaneous power when a driver exposes both. `tempN_max` and `tempN_crit` are collected as
kernel-reported `SensorLimit` values linked to the sensor id, never as measurements or safety
recommendations. `_alarm`, `_enable` and PWM control attributes are not treated as measurements
(PWM is a control value and is not read).

Thermal zones are listed separately with their zone type. They may mirror a hwmon sensor; both
are kept because they are distinct kernel interfaces, and each retains its provenance.

Thermal cooling devices are read from `/sys/class/thermal/cooling_device*/` (`type`,
`max_state`, `cur_state`). This is strictly read-only: HardwareScope never writes a cooling
state, changes a fan curve or alters a thermal policy. The state is exposed as topology nodes
and metrics with explicit permission/unsupported states.

## Graphics

| Source | Vendor | Metrics |
| --- | --- | --- |
| DRM sysfs | AMD/Intel | utilization, VRAM used/total, PCIe link |
| hwmon (attached to DRM device) | AMD/Intel | temperature (edge/junction/memory by label), power, fan, frequency |
| `pp_dpm_sclk` | AMD | current shader clock (marked entry) |
| `gt_cur_freq_mhz` | Intel | current GT frequency |
| NVML | NVIDIA | utilization, memory utilization, encoder/decoder utilization where reported, hardware-reported throttle reasons, power/thermal limits and ECC counters where reported, VRAM, temperature, power, clocks, fan, P-state, PCIe generation/width |

The GPU collector's NVML state (`available`, `unavailable (library not loaded)` or
`not queried yet`) is surfaced in the Topology capability matrix as `gpu.nvml` and as health
evidence. It is never converted into a telemetry value.

Engine-specific utilization is vendor-dependent. NVML encoder/decoder utilization is used
when reported; DRM/hwmon adapters report `Unsupported` rather than an invented engine value.
Individual missing engines remain `NotSampled` or `Unsupported`, never zero. The Topology
matrix exposes `gpu.engine_utilization` for the aggregate capability.

NVML throttle reasons are preserved as hardware-reported bit flags (idle, application clocks,
software power cap, hardware slowdown, sync boost, software/hardware thermal, hardware power
brake, display clock) with any unknown bits recorded. They are evidence that throttling
occurred, not proof of its cause. DRM/hwmon adapters report `Unsupported`; the Topology matrix
exposes `gpu.throttle_reasons`.

NVML power limits (enforced, configured, default, minimum, maximum) and thermal thresholds
(slowdown, shutdown, GPU maximum, memory maximum) are read-only vendor-reported values in watts
and degrees Celsius. They are not HardwareScope recommendations. Missing values stay
unsupported; the Topology matrix exposes `gpu.power_limit` and `gpu.thermal_limit`.

NVML ECC mode, corrected/uncorrected volatile and aggregate counters and pending
retired pages are kept separate. Volatile counters reset when the driver loads;
aggregate counters persist across reboots. DRM/hwmon adapters report `Unsupported`.
The Topology matrix exposes `gpu.ecc`, and uncorrected volatile errors or pending
retired pages raise health attention rather than being hidden.

### GPU wake policy

A suspended discrete GPU can consume extra power if queried. HardwareScope reads
`/sys/bus/pci/devices/<addr>/power/runtime_status` first. Under the default **conservative**
policy, NVML is not initialized or queried unless the GPU is already `active`. The user can
explicitly select **aggressive** polling in Settings. Runtime power management is never
disabled or modified.

NVML queries also keep an awake GPU from suspending. Under the conservative policy, sampling
therefore stops after ten seconds without utilization, the NVML session is closed for 45
seconds and the readings are reported as temporarily unavailable. When the GPU suspends, it
is read again as soon as something else wakes it. When it stays awake anyway, for example
because it drives a display, readings resume and the next pause is tried after 15 minutes.

NVML is initialized lazily and only if the policy permits. Missing libraries produce
unavailable metrics, never a crash.

## SMART / NVMe health

| Property | Detail |
| --- | --- |
| Interfaces | `smartctl -j -H -A -n standby,0 <device>`, fallback `nvme smart-log -o json <device>` |
| Trigger | Explicit user action per drive; never polled automatically |
| Permissions | Usually root; results are `permission_restricted` otherwise (no `sudo`) |
| Safety | Read-only query, absolute trusted tool path, explicit argv, cleared environment, 5 s timeout, 1 MiB output cap, child killed on timeout, `-n standby,0` avoids waking a sleeping drive |

smartctl's exit status is a bitmask (command-line error, open failure, SMART command
failure, failing disk, pre-fail attribute, failed health assessment, error log, self-test
log). A non-zero status is interpreted, not treated as a plain execution failure; valid JSON
still yields data.

NVMe data units are converted as `units × 512000` bytes. These are **host** read/written
counters, not internal NAND writes. ATA attributes are mapped only for established IDs
(5 reallocated, 197 pending, 198 uncorrectable, 199 CRC), and all attributes are shown
verbatim for the health table. No SSD lifetime prediction is computed, and `nvme-cli` output
never invents an overall health verdict. Its Kelvin temperature is converted only when the
value is clearly in the Kelvin range.

## PCI inventory

Targeted `/sys/bus/pci/devices/*` reads: vendor/device/subsystem IDs, 24-bit class, kernel
driver, NUMA node, IOMMU group, current/max PCIe speed and width. Configuration space is never
opened or written. Class names describe the PCI class only; no marketing device names are
invented from numeric IDs.

PCIe Advanced Error Reporting counters are read from `aer_dev_correctable`,
`aer_dev_nonfatal` and `aer_dev_fatal` when present. Entries are bounded, malformed
lines are ignored and `TOTAL_ERR_*` rows are omitted because they already
aggregate the individual counters. Missing files are `unsupported`, empty files
are `not_sampled` and permission failures stay `permission_restricted`. Counters
are cumulative hardware-reported errors, not proof of a current fault.

Successive inventories also compare current PCIe link width and speed. Changes
become incident events; a value below the function's reported maximum is marked
as degraded, with the explicit limitation that PCIe power management can
legitimately narrow or slow an idle link. A link change is evidence, not proof
of a fault.

## USB inventory

Targeted `/sys/bus/usb/devices/*` reads for devices and hubs (interfaces are skipped):
manufacturer, product, vendor/product IDs, base class, USB version, negotiated speed,
topology name, parent, driver and declared maximum power. Serial numbers are never read,
endpoints are not accessed and no USB traffic is captured. Hotplug is reflected by an explicit
inventory refresh. Successive inventories are compared deterministically by topology name:
appearance, disappearance, negotiated-speed change and driver change become evidence-bearing
incident events with kernel-reported provenance. No event claims a cause.

## Power and battery

| Property | Detail |
| --- | --- |
| Interfaces | `/sys/class/power_supply/*`, `/sys/class/powercap/*` |
| Permissions | Energy counters are commonly root-only; reported as `permission_restricted` |

Energy is read from `energy_*` (µWh) or derived as `charge (µAh) × voltage (µV) / 10¹²` Wh,
using `voltage_min_design` when reported and `voltage_now` otherwise. Supplies with scope `Device`
(mice, headsets, connected phones) do not power the computer and are not listed. AC power is
online when any adapter or USB port reports it.
Power is `power_now` (µW) or `current × voltage`. Health is
`energy_full / energy_full_design × 100`, explicitly an estimate. Remaining time requires a
positive power value and is an estimate, never a guarantee. `technology` is preserved verbatim
as optional battery chemistry ("Li-ion", "Li-poly", ...); absence stays unavailable.

Successive samples compare each battery by name. Charging/discharging/full/not-charging
transitions, AC-online transitions and battery appearance/disappearance become deterministic
incident events. Capacity drift alone is not an event. A simultaneous AC transition is marked
as temporal context, never as the cause of a health change.

RAPL average power uses energy deltas over a monotonic interval. Wraparound adds
`max_energy_range_uj` when the counter decreases. Invalid intervals, missing range information
and implausible deltas are rejected. Overlapping domains are displayed separately and never
summed into "total system power".

## Processes

| Property | Detail |
| --- | --- |
| Interfaces | `/proc/<pid>/stat`, `/proc/<pid>/io` (if readable) |
| Never read | command line, environment, memory contents |
| CPU scale | Per logical processor: 100 % = one fully busy CPU; multi-threaded processes can exceed 100 % |

RSS is the resident set size from the kernel (pages × page size) and is not claimed to be exact
unique physical memory. Disappearing PIDs are removed from the delta map. I/O byte counters may
be permission-restricted.

## System, DMI and OS

`/etc/os-release`, `/proc/sys/kernel/osrelease`, `/proc/uptime`, targeted
`/sys/class/dmi/id/*` fields and a few standard locale/session environment variables. Serial
numbers, machine IDs, hostnames and usernames are never read. Placeholder DMI strings
("To Be Filled By O.E.M.", "Default string", ...) are treated as unavailable. Virtualization is
reported only from known DMI signatures or the CPU hypervisor flag; containers only from
well-known markers (`/.dockerenv`, `/run/systemd/container`, cgroup names).

SMBIOS type 17 memory-device entries are read from `/sys/firmware/dmi/entries/17-*/raw`.
Device locator (slot), bank locator, part number, size, form factor, memory type, rated/configured
speed and manufacturer are retained as bounded strings. Serial numbers and asset tags are
never retained. Missing or unreadable entries are reported as unsupported, restricted or
invalid rather than as zero-capacity modules.
