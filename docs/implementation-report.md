# Implementation report

## Project state

| Item | Value |
| --- | --- |
| Application | HardwareScope 0.1.0 |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Initial implementation commit | `9fc4657` (`Implement HardwareScope 0.1.0`) |
| Latest code commit | `471422b` (`Install X11 development libraries in CI`) |
| Working tree | Documentation updates follow the verified code commits on `main` |
| Build configuration | Debug for tests; release with thin LTO and 4 codegen units |
| Toolchain | Rust 1.100.0, pinned in `rust-toolchain.toml` (matches upstream GPUI 0.3.0) |
| GUI stack | GPUI 0.3.0, gpui_platform 0.3.0 (Wayland/X11) |

The repository already existed on `main` with a single `first commit`; its history was preserved
and the implementation was pushed as a normal fast-forward (`bf49474..9fc4657`). No history was
rewritten and no force push was used.

## Implementation

### Completed milestones

- **A - Native foundation**: package, AGENTS.md rules, official toolchain, GPUI window, theme
  system, navigation shell, settings model, documentation, tests.
- **B - Real monitoring**: hardware discovery, CPU/memory/storage/network/sensor/battery/OS
  collectors, central sampling engine, live dashboard, bounded chart history.
- **C - Professional coverage**: detailed CPU, GPU inventory and telemetry (AMD/Intel hwmon,
  NVIDIA NVML with no-wake policy), storage inventory, unified sensor workspace, DMI,
  processes and power/battery pages. SMART is documented as deferred.
- **D - Productivity and history**: favorites, search, filtering, sorting, opt-in SQLite
  recording, reports, privacy controls, settings, EN/RO localization, threshold alerts.
- **E - Controlled benchmarks**: CPU integer/float/hash, memory copy/latency, safe storage
  file workload, cancellation, progress, persistence, methodology.
- **F - Engineering verification**: formatting, clippy, tests, release build, startup check,
  real-hardware cross-checks, performance measurement, docs, CI, commit and push.

### Collectors implemented

CPU (inventory, `/proc/stat` utilization, per-core frequency, load, context switches and
interrupts), memory and swap with PSI pressure, block-device inventory and diskstats activity,
network interfaces and throughput, hwmon/thermal sensors, DRM/hwmon/NVML graphics, batteries and
RAPL domains, processes, and DMI/OS/system inventory.

### Supported metrics

CPU and per-core utilization, user/system/idle/iowait/IRQ split, reported frequency, load
average; memory total/available/used/free/cached/buffers/shared/reclaimable, swap and pressure;
per-disk throughput, IOPS, utilization, latency, queue depth and lifetime host bytes; per-interface
RX/TX bytes, packets, errors and drops; normalized temperatures, fans, voltages, currents,
power, energy, frequency, utilization and humidity; GPU utilization, memory utilization, VRAM,
temperature, hotspot/memory temperature where labeled, clocks, power, fan, P-state and PCIe link;
battery charge/health estimate/remaining-time estimate/power/voltage/current/cycles/AC state;
RAPL domain energy and average power with wraparound handling.

### GUI features

Single native workspace with a collapsible sidebar and 15 pages (Overview, Processor,
Graphics, Memory, Motherboard, Storage, Sensors, Power, Network, Processes, System, Benchmarks,
History, Reports, Settings), dark/light/system themes, EN/RO localization, live multi-series
canvas charts, searchable/filterable sensor and process views, virtualized process rows,
favorites/hiding, session statistics, pause/resume, benchmark controls, recording controls,
report scope/format selection with preview and save, and alert configuration.

### History, reports, benchmarks, localization

- Recording is opt-in into SQLite (WAL, versioned schema, batched transactions, retention,
  interrupted-session recovery).
- Reports support text, JSON, CSV and HTML with redaction by default.
- Benchmarks are explicit, bounded and cancellable; storage runs use a unique file that is
  always removed.
- English and Romanian strings are embedded from `locales/*.json` with a key-parity test.

## Verification

### Automated tests

| Suite | Executed | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| Library unit tests | 129 | 129 | 0 | 0 |
| Binary (UI/state) unit tests | 4 | 4 | 0 | 0 |
| **Total** | **133** | **133** | **0** | **0** |

Additional checks:

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --all-targets -- -D warnings` | Pass, no warnings |
| `cargo build --release` | Pass |
| `cargo doc --no-deps` with `-D warnings` | Pass |
| GitHub Actions CI | Run `49429764592` for commit `471422b`: **passed** (all steps, including release build) |

No test is skipped, ignored or weakened. Tests do not require root, a GPU, a physical disk or
the developer's desktop.

The first CI run (`49429026788`) failed at linking because the runner lacked X11 development
libraries (`-lxcb`, `-lxkbcommon-x11`). The workflow now installs `libxcb1-dev` and
`libxkbcommon-x11-dev`; the follow-up run (`49429764592`) passed every step.

### Fixture-based verification

Synthetic `/proc` and `/sys` content covers CPU accounting (including guest subtraction and
counter resets), memory accounting, diskstats 512-byte sectors, network deltas, hwmon unit
normalization, negative temperatures, malformed values, duplicate sensor identities, battery
conversions, RAPL wraparound, cyclic sysfs links, process stat parsing, storage/report
sanitization, SQLite migrations and retention, benchmark cancellation and cleanup, alerts and
UI state.

### Actual hardware verification

Performed on the development laptop (Ubuntu 26.04, Wayland, kernel 7.0.0-48, AMD Ryzen 9
9955HX, 30 GiB RAM, AMD iGPU + NVIDIA dGPU, two NVMe drives, Wi-Fi/Ethernet, one battery):

- The native GPUI window launched and ran without errors.
- CPU model, 16 cores / 32 logical processors, caches and flags were displayed.
- CPU utilization updated from real `/proc/stat` deltas; reported frequency came from cpufreq.
- Memory totals matched `free -b` within sampling tolerance (for example 32,229,261,312 B total).
- hwmon temperatures and fan speeds matched the independent `sensors` tool within a few degrees
  or RPM: AMD edge 72 vs 73 °C, Tctl 93.875 vs 93.9 °C, Tccd1 93.125 vs 93.1 °C, NVMe 40.85 vs
  40.9 °C, CPU fan 4200 vs 4260 RPM. Differences are expected because samples are not simultaneous.
- Battery capacity/status matched `/sys/class/power_supply/BAT0` (100 %, Full).
- Both graphics adapters were detected; the suspended NVIDIA GPU was not queried (conservative
  policy), while the AMD iGPU exposed temperature, power, clocks and utilization.
- RAPL energy counters were permission-restricted on this machine and were reported as such,
  not as zero.
- Pause/resume and worker shutdown are covered by the sampling-engine test; the timed GUI run
  was terminated after measurement.

Not verified on real hardware: Intel CPUs/GPUs, NVIDIA telemetry (GPU suspended), SMART data,
other distributions and other storage transports. Those rely on fixtures or are documented as
unavailable.

## Performance

Measured on the release binary with a single GUI instance, an 8-second window after a 3-second
warm-up, reading `/proc/<pid>/stat`, `/proc/<pid>/status` and `/proc/<pid>/io`.

| Measurement | Result |
| --- | --- |
| First telemetry sample (application construction to first ingested snapshot) | 425 ms |
| Sampling work per snapshot | 110 ms (initial full sample) |
| CPU usage, ordinary monitoring (all process threads) | 0.75 % of one core |
| Resident memory | 204.1 MiB |
| Threads | 56 (GPUI's runtime and GPU stack plus one HardwareScope sampler) |
| Open file descriptors | 77 |
| Disk writes during the 8 s monitoring window | 0 bytes (86,016 B written once at startup for the database/schema) |

The CPU goal of low single-digit usage is met. Memory is bounded and dominated by GPUI, the
Vulkan driver and font caches; it is not claimed to be minimal. Ordinary monitoring performs no
continuous disk writes while recording is disabled. Sampling interval defaults to one second
with processes and GPU telemetry every second tick.

## Limitations

- SMART/NVMe health is not implemented: on most systems it requires a privileged external tool,
  and HardwareScope never requests elevation. `smartctl` exists on the development machine but
  would return permission errors for the drives without root.
- Intel CPU/GPU and NVIDIA live telemetry were not verified on real hardware; NVIDIA was
  suspended and intentionally skipped. Vendor behavior is covered by fixtures only.
- PCI/USB inventory is limited to graphics adapters plus DMI data.
- GPU benchmarks are deferred; no arbitrary animation is presented as a GPU benchmark.
- Automated GPUI pixel/render tests are not implemented; startup smoke verification and pure UI
  state tests are used instead. Visual quality was assessed manually.
- Accessibility-standard conformance has not been audited.
- Storage benchmark destinations use a confirmed system temporary directory because GPUI has no
  built-in file dialog.
- Battery health and remaining time are estimates; storage read benchmarks may include page
  cache effects; process RSS is not exact unique physical memory.
- The system theme is resolved from `GTK_THEME`/`COLORFGBG` with a dark fallback.
- Only Linux collectors exist; no Windows, macOS or FreeBSD support is claimed.
- Project licensing is pending; see `docs/third-party-components.md`.

## Usage

| Purpose | Command |
| --- | --- |
| Development launch | `cargo run` |
| Release launch | `cargo build --release` then `./target/release/hardwarescope` |
| Headless inventory | `./target/debug/hardwarescope inventory` (or `--json`) |
| Headless telemetry | `./target/debug/hardwarescope snapshot --count 2` |
| Tests | `cargo test --locked` |
| CI-equivalent checks | `cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked` |

Optional external requirements: a Vulkan-capable GPU driver to open the window, and
`libnvidia-ml.so` for NVIDIA telemetry. No elevated privileges are needed for ordinary
operation. Storage benchmarks require the user to confirm the destination directory in the UI.
