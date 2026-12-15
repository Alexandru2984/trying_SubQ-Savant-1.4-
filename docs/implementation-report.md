# Implementation report

## Project state

| Item | Value |
| --- | --- |
| Application | HardwareScope **0.4.0** |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Starting commit | `f918359` |
| Verified code commit | `bee5ffd` (`Release HardwareScope 0.4.0`) |
| CI | Run `49450725825` for `bee5ffd`: **passed** |
| Working tree | Clean after the final push |
| Toolchain | Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0) |
| GUI stack | GPUI 0.3.0, gpui_platform 0.3.0 (Wayland/X11) |
| Build configuration | Debug for tests; release with thin LTO and 4 codegen units |

This is an incremental continuation of 0.3.0: the architecture, collectors, persistence,
localization and GPUI foundation were preserved.

## Confirmed defects corrected

| Defect | Evidence | Correction | Regression coverage |
| --- | --- | --- | --- |
| `/proc/meminfo` plain counts were multiplied by 1024 | `extended_memory_fields_are_reported` failed: `HugePages_Total: 4` became 4096 | Parse the unit: only `kB` entries are converted; counts stay counts | Memory unit tests |
| Thermal trip-point order depended on directory order | `thermal_trip_points_are_reported_not_invented` failed intermittently | Sort sysfs entries before parsing | Same test, deterministic |
| Idle-state test expectations were arithmetically wrong | Residency/usage assertions failed | Corrected expectations; implementation formula documented and tested | `idle_collector_aggregates_and_handles_resets` |

The residual concerns listed for 0.4.0 (recording continuity, inventory refresh, SMART process
lifecycle, profile ownership, multi-GPU selection) were already corrected in 0.3.0; their tests
still pass unchanged and no new defect was found in them.

## New capabilities

### Diagn\\ostics and hardware information

- **CPU topology** from sysfs: packages, physical cores, sibling threads, per-core NUMA node,
  offline logical processors, and core classes only when the kernel exposes separate PMUs.
  Interactive selection in the Processor page shows package/core/NUMA/siblings and live
  per-processor usage and frequency.
- **CPU idle states** with kernel driver, exit latency, target residency, delta usage and
  residency percentage averaged over processors with valid deltas. Counter resets and CPU
  hotplug are excluded rather than producing bogus percentages.
- **Thermal-throttle counters** per logical processor and package where the kernel exposes
  them. Absence is `unsupported`; a lower clock is never called throttling.
- **CPU vulnerability status** from `/sys/devices/system/cpu/vulnerabilities/*`, preserved
  verbatim and classified only for presentation.
- **Thermal trip points** from thermal zones, shown as device-reported limits.
- **Memory diagnostics**: anonymous memory, slab, huge pages and size, minor/major page-fault
  rates, zram devices from documented `mm_stat`, zswap state and per-NUMA-node memory.
- **PCI hierarchy**: parent bridge derived from the canonical sysfs path; tree rendering.
- **USB hierarchy**: topology tree with class, IDs, speed, driver, declared power.
- **Sensor inspector**: details, source, unit, availability, age, min/max/avg, history chart,
  favorite/hide, per-sensor reset, clipboard copy and alert creation where a sound aggregate
  metric exists.

### Performance laboratory

- **Random 4 KiB storage workload** on an owned benchmark file: aligned positioned reads and
  writes, every fourth operation synchronized, IOPS, throughput and latency statistics.
- **Latency summary**: nearest-rank minimum, mean, p50, p95, p99 and maximum over up to
  100,000 stored samples; methodology is documented in the result notes.

### Monitoring and application

- Optional **local desktop notifications** for alert events (opt-in, deduplicated by rule tag)
  and alert acknowledgment.
- Sensor groups, metric inspector, dashboard customization and directory selection from
  0.3.x remain in place.
- Source organization: `ui/cpu_views.rs` (CPU diagnostic views) and `ui/device_tree.rs`
  (hierarchical device ordering) extracted from the page module.

## Verification

### Automated tests

| Suite | Executed | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| Library | 209 | 209 | 0 | 0 |
| Binary (4 unit + 14 GPUI interaction + 2 device-tree) | 20 | 20 | 0 | 0 |
| **Total** | **229** | **229** | **0** | **0** |

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --all-targets -- -D warnings`: pass, no warnings.
- `cargo build --release`: pass.
- `cargo doc --no-deps` with `-D warnings`: pass.

### GPUI interaction tests

Using the official `test-support` feature, `#[gpui::test]`, `TestAppContext`,
`add_window_view`, debug selectors, simulated clicks, text input and file-prompt responses:

`navigation_click_changes_page`, `theme_and_language_clicks_update_state`,
`search_input_filters_sensors`, `favorite_sensor_click_updates_state`,
`benchmark_controls_update_configuration`, `alert_can_be_added_from_the_interface`,
`directory_chooser_sets_benchmark_destination`, `dashboard_layout_can_be_reordered_pinned_removed_and_restored`,
`gpu_selection_prefers_live_adapter_and_remembers_choice`, `sensor_groups_collapse_and_expand`,
`cpu_topology_selection_updates_inspector`, `metric_inspector_actions_update_state_and_clipboard`,
`alert_notification_is_delivered_only_when_enabled`,
`secondary_instance_does_not_persist_settings`.

They assert entity state and real outputs (clipboard contents, delivered notifications, stored
paths). They use an isolated in-memory app state and never touch the real profile or desktop.

### End-to-end workflows

Interaction coverage is application-scoped. A complete restart-and-reopen workflow (persisting a
workspace, closing the application and inspecting it in a new process) is not automated; it is
covered indirectly by settings round-trip tests, database tests and the GPUI tests. This gap is
explicitly reported rather than counted as verified.

### Real-hardware verification

On the development laptop (Ubuntu 26.04, Wayland, kernel 7.0.0-48, AMD Ryzen 9 9955HX, 30 GiB,
AMD iGPU + suspended NVIDIA dGPU, two NVMe drives, battery):

- CPU topology: 1 package, 16 cores, 32 logical processors; NUMA node 0 covers 0-31.
- Idle-state residency on a real sample: states 0-3 at approximately 0.0002 / 0.11 / 1.31 /
  95.42 %.
- Thermal-throttle counters: `unsupported` on this AMD platform (no Intel
  `thermal_throttle` files) - reported, not zero.
- Vulnerability statuses are read from the same kernel files `lscpu` summarizes.
- Memory, hwmon temperatures/fans and battery values matched independent tools in the 0.3.0
  baseline and the collectors are unchanged.
- PCI: 45 devices, matching `lspci` (45). USB: 11 devices, matching `lsusb` (11).
- The suspended NVIDIA GPU is not queried; the AMD iGPU provides telemetry.
- SMART on a real NVMe returns `permission_restricted` without root; no elevation is requested.

Not verified on real hardware: Intel CPUs/GPUs, live NVIDIA telemetry, SMART values, GPU
compute. Those are fixture-only or explicitly unsupported.

## Performance

Method: release binary, one GUI instance, 180 samples at one-second intervals after a
three-second warm-up (182.6-second window), reading `/proc/<pid>/stat`,
`/proc/<pid>/status` and `/proc/<pid>/io`. HardwareScope runs on ordinary monitoring with the
default one-second interval.

| Measurement | 0.3.0 (reference) | 0.4.0 (final run) |
| --- | --- | --- |
| First telemetry sample | 421 ms | 441 ms |
| Initial sampling work | 54.7 ms | 113.2 ms |
| CPU average | 1.02 % of one core | 1.60 % of one core |
| CPU peak (1 s) | 3.00 % | 3.00 % |
| RSS peak / steady | 199.7 / 199.7 MiB | 200.0 / 200.0 MiB |
| RSS growth after warm-up | +0.7 MiB / 177 s | +0.9 MiB / 177 s |
| Threads / descriptors | 52 / 78 | 52 / 78 |
| Continuous disk writes | 0 B | 0 B (36,864 B once at startup) |

Two independent 0.4.0 runs measured 1.63 % and 1.60 % average CPU with 199.9-200.0 MiB RSS, so the
figures are repeatable within this environment. The average CPU is higher than the 0.3.0
reference; the expanded CPU idle-state, throttle, memory NUMA/zram and topology diagnostics read
more attributes per interval. This is a reported measurement, not a claimed improvement, and no
optimization was applied. Peak CPU, memory and thread counts remain stable, memory growth over
three minutes is under 1 MiB, and ordinary monitoring still produces no continuous disk writes.

Threads and descriptors include GPUI, the Vulkan driver and font caches. HardwareScope owns one
sampling worker, plus short-lived recording, benchmark, export, SMART and inventory workers when
those features are active. Replaced (unconsumed) snapshots were not recorded externally in this
run; the bounded latest-slot policy is covered by unit tests instead.

## Database and settings migrations

- No SQLite schema change was required in 0.4.0; schema version remains 1 and existing
  recordings/results remain readable.
- Settings gained fields with `#[serde(default)]`-style struct defaults: dashboard cards and
  pinning, density, chart window, selected GPU, destination directories, notification
  preference and collapsed sensor groups. Old settings load with safe defaults, and validation
  clamps untrusted values.
- Round-trip, corrupt-file fallback, invalid-value clamping, concurrent saves and symlink safety
  are covered by tests.

## Dependency changes

No new runtime dependencies were added in 0.4.0. The GPUI `test-support` development feature
(and its transitive test-only crates) was already introduced in 0.3.0. `Cargo.lock` is
committed.

## Remaining limitations

- Chart hover/crosshair inspection, workspace profiles, hardware snapshots and comparison, the
  diagnostics center, recorded-session charts/comparison, command palette, tray, compact window
  and SVG icons remain unimplemented.
- GPU compute benchmarking is deferred: no compatible compute backend was added, and GPUI's
  renderer is not a benchmark API. No GPU performance is claimed.
- Compression, direct-I/O and multi-thread scaling benchmark suites are not implemented.
- Automatic hotplug is not implemented; inventory refresh is explicit. USB topology updates
  after refresh.
- Real SMART values require root; NVIDIA live telemetry remains unverified while suspended.
- Accessibility conformance has not been audited.
- Project licensing remains pending.

## Usage

| Purpose | Command |
| --- | --- |
| Development launch | `cargo run` |
| Release launch | `cargo build --release` then `./target/release/hardwarescope` |
| Headless inventory | `./target/debug/hardwarescope inventory [--json]` |
| Headless telemetry | `./target/debug/hardwarescope snapshot --count 2` |
| SMART query | `./target/debug/hardwarescope smart nvme0n1` |
| Tests | `cargo test --locked` |
| GPUI interaction tests | `cargo test --bin hardwarescope` |

Executable path: `target/release/hardwarescope` (or `target/debug/hardwarescope`).
