# Hardware health profiles

`src/health.rs` produces explainable, point-in-time health profiles from
existing read-only telemetry. It has no composite score and does not predict
component failure.

## States

`Healthy` < `Unsupported` < `Unknown` < `Attention` < `Degraded` < `Critical`

The overall state is the maximum component state. `Attention` means evidence
warrants inspection, not that a component is failing. `Critical` is reserved for
hard device-reported indicators such as a failed SMART health assessment or a
non-zero NVMe critical warning.

## Evidence and provenance

Each `HealthEvidence` records:

- measured, derived, estimated or hardware-reported nature;
- metric identifier, value and unit;
- bounded explanatory text;
- source interface;
- availability.

Missing measurements and limitations are stored separately. A permission-
restricted SMART query is `Unknown`, not `Healthy`; a stale GPU reading is
`Unknown`, not a fresh measurement.

## Components

- **CPU:** maximum hwmon temperature, throttle counter delta, utilization,
  energy-performance preference, advertised/configured/base frequency limits,
  available frequency steps, read-only thermal cooling-device state and missing
  power domains. Cooling state is evidence, not a fan-control recommendation. These capability values
  are evidence, not a thermal diagnosis.
- **GPU:** per-adapter temperature, hotspot, utilization, power,
  encoder/decoder engine utilization and hardware-reported throttle reasons
  when the vendor interface exposes them, plus vendor-reported power limits,
  thermal thresholds and ECC counters; missing engines, throttle data, limits or
  ECC data are listed as unsupported or not sampled. Volatile and aggregate ECC
  counters remain separate. A throttle reason raises attention but does not by
  itself prove a thermal cause. Reaching a reported slowdown threshold is
  treated as attention with an explicit limitation. Stale telemetry stays
  unknown.
- **Memory:** `MemAvailable`, PSI pressure, swap activity and per-swap-area
  usage, NUMA distance/CPU topology, SMBIOS memory-module inventory
  availability, EDAC ECC counters when exposed, and explicit missing-ECC data
  otherwise. Uncorrected ECC errors are
  critical hardware-reported evidence; corrected errors raise attention.
  Controller and DIMM rows are never summed together. NUMA distances are
  relative kernel topology values, not measured latency. Serial numbers and
  asset tags are never retained.
- **Storage:** SMART/NVMe health, critical warning, media errors, sector
  indicators, spare, endurance, temperature, power-on hours and live latency.
- **Filesystems:** total/available/used byte capacity and inode total/free
  counts per mount with explicit attention/degraded/critical screening
  thresholds. Missing capacity is `Unknown`; mount, filesystem-type and
  capacity-state changes also enter the incident timeline. Paths are redacted
  and duplicate mounts are not summed.
- **Battery:** estimated full/design capacity, cycles, power, charge status,
  AC state and estimated remaining time. Charge/discharge and AC transitions
  also enter the incident timeline; a simultaneous AC transition is context,
  not a proven cause.
- **Network:** interface up/down inventory, virtual-interface count,
  error/drop counters and negotiated-speed utilization. Link-down or errors
  raise attention; utilization ≥90 % raises attention as a capacity indicator,
  not a fault. All-unknown link states stay unknown. State changes also enter
  the incident timeline.
- **PCIe:** AER correctable, non-fatal and fatal error counters per PCI
  function, with totals across non-overlapping devices, plus link width/speed
  degradation against each function's reported maximum. Non-zero counters or a
  narrowed link raise attention as hardware-reported evidence; they do not prove
  a current fault because link power management can reduce width/speed. Missing
  or permission-restricted AER data stays explicit.
- **USB:** device/hub inventory, negotiated speed and driver availability.
  Missing speed or driver is listed explicitly; connection and property changes
  also enter the incident timeline.
- **Sensors:** available, permission-restricted and total readings.
- **Collectors:** isolated collector errors.

## Persistence and comparison

Profiles are saved in SQLite schema v8 (`health_profiles`) with bounded JSON
payloads, a session link (`ON DELETE SET NULL`) and indexed creation time.
Payloads are validated before insert and again on load. `compare_profiles`
reports component-level new/removed/improved/worsened/unchanged states without
claiming that a driver or sensor rename means the physical hardware changed.

## Workspace

The Topology page shows the latest profile, evidence counts, missing data and
per-component states. “Refresh health” inspects the current snapshot, persists
the profile when storage is owned, and updates the display.

The same panel is a persisted history browser: it lists up to 20 saved profiles,
lets the user mark any two as A and B, and compares them with explicit overall
and per-component change states. Comparison never predicts failure; a worse
state means more evidence of a problem, not a probability of imminent failure.
