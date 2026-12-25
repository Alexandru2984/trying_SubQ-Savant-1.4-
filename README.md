# HardwareScope

**Native hardware monitoring, diagnostics and benchmarking for Linux.**

HardwareScope is a desktop application written in Rust with [GPUI](https://gpui.rs/). It reads
documented, read-only kernel interfaces (`/proc`, `/sys`, hwmon, DRM, powercap, power-supply,
DMI, NVML) and presents the result as a single native workspace: live telemetry, hardware
inventory, a unified sensor browser, process monitoring, bounded benchmarks, local recordings
and privacy-conscious diagnostic reports.

[![CI](https://github.com/Alexandru2984/trying_SubQ-Savant-1.4-/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Alexandru2984/trying_SubQ-Savant-1.4-/actions/workflows/ci.yml)

## Product objectives

- Be useful on a real machine, with real readings, without a cloud service or account.
- Never fabricate a value: an unavailable sensor is an explicit availability state, never `0`.
- Stay lightweight: bounded buffers, one sampling worker, no disk writes when recording is off.
- Keep hardware access strictly read-only and never require root for ordinary operation.
- Offer a coherent, modern native interface rather than a collection of demo pages.

## 1.2.0-dev development

Development continues on `development/1.2.0`, created from the verified
`development/1.1.0` baseline. The first phase adds a unified power/energy
measurement model with explicit units, domains, provenance, quality states,
counter semantics and bounded trapezoidal integration. See
[docs/energy-model.md](docs/energy-model.md) and
[docs/milestone-1.2.0.md](docs/milestone-1.2.0.md).

## 1.1.0-dev development

Developed on `development/1.1.0` from the verified 1.0.0-rc.1 baseline and
merged into `main` together with 1.2.0-dev. The first phase adds persistent hardware configuration
snapshots: bounded component identities (stable or explicitly session-local),
attributes with explicit availability and source, deterministic change
detection with observed/uncertain certainty, and local history schema v12.
CLI: `hardwarescope configuration capture|list|show|diff`. Behavioral profiles
with context-aware robust baselines and schema v13, an evidence-driven
diagnostic engine with CLI `diagnose`, longitudinal trends with CLI `trend`, and
a native Behavioral Profiles workspace, a Health Trends workspace and a
Comparison workspace are implemented so far. The built-in
labelled scenario dataset and `evaluate` CLI provide measured (synthetic)
diagnostic metrics. A bounded system-event timeline with CLI `timeline` merges
events, findings, profile revisions, configuration changes and benchmark
markers. See
[docs/configuration-snapshots.md](docs/configuration-snapshots.md),
[docs/behavioral-profiles.md](docs/behavioral-profiles.md),
[docs/diagnostic-engine.md](docs/diagnostic-engine.md),
[docs/longitudinal-trends.md](docs/longitudinal-trends.md),
[docs/diagnostic-evaluation.md](docs/diagnostic-evaluation.md),
[docs/system-events.md](docs/system-events.md),
[docs/local-observation-1.1.0-dev.md](docs/local-observation-1.1.0-dev.md) and
[docs/milestone-1.1.0.md](docs/milestone-1.1.0.md).

## Implemented in 1.0.0-rc.1

| Area | What is implemented |
| --- | --- |
| Workspace | One native GPUI window, collapsible sidebar, 20 sections, dark/light/system theme, English/Romanian localization, configurable overview cards with pinning/reordering/density/chart window, multi-GPU selection with remembered choice |
| Distributed monitoring (optional) | Headless `hardwarescope-agent`, self-hosted `hardwarescope-collector` with optional active/passive HA on shared storage, and a read-only GPUI Infrastructure workspace. Standalone use needs no collector. One SQLite collector database, no broker, no Kubernetes and no external database |
| Firmware interoperability | Independent Rust implementation of FirmwareScope Exchange Contract v1 (commit `665fcae`): bounded validation, domain separation, legacy virtual-observation conversion, real hardware observation export, metadata-only privacy. Real FirmwareScope 0.9.0 validator acceptance of a HardwareScope document; 8 valid and 6 invalid golden fixtures agree |
| Firmware intelligence | Persistent firmware observations, imported FirmwareScope metadata (deduplicated by SHA-256), longitudinal revision history with uncertain transition intervals, neutral local/imported discrepancy matrix, and a native GPUI workspace with off-thread read-only queries and loading/empty/failed/stale/cancelled states. Local history schema v10 (firmware tables added in v9); migrations tested from v8 |
| Benchmark campaigns | Persistent, bounded campaign metadata spanning local and remote steps with intended vs actual configuration, platform/firmware/power/OS conditions, explicit lifecycle transitions and provenance. Comparisons flag incomparability rather than attributing change to firmware; campaigns never authorize remote work. Local history schema v10 |
| Cross-domain hypotheses | Persistent analyst-authored hypotheses linked to incidents, firmware observations, imported FirmwareScope metadata, benchmarks, campaigns, anomalies and diagnoses as supporting, contradicting or contextual evidence. Status is derived from evidence, domains stay labelled, local references resolve to available/missing/unverified, and confirmation is never automatic. Investigation panel plus CLI. Local history schema v11 |
| Agent | Reuses the same collectors as the desktop; CPU/memory/swap/pressure, storage, filesystems, network, sensors, GPU, battery, power, load, uptime and inventory; explicit collector enable/disable; interval and spool limits; no GPUI in headless builds |
| Collector transport | TLS via rustls with a collector-generated CA and strict server verification; per-host HMAC-SHA256 request authentication, key generations, anti-replay nonces, bounded frames, timeouts and per-host rate limits |
| Enrollment and identity | Stable `h_…` identity independent of IP/hostname/serial, short-lived single-use tokens hashed at rest, explicit host metadata/groups/tags, credential rotation, revocation, disable and confirmed removal, cloned-instance conflict detection |
| Multi-host storage | Versioned SQLite fleet schema with per-host isolation, duplicate `batch_id` suppression, source and ingestion timestamps, heartbeats, agent status, containers, services, service checks, alert rules/events, maintenance windows and retention |
| Offline delivery | Bounded persistent spool (count/bytes/age), atomic writes, explicit loss records, exponential backoff with jitter and duplicate-safe retries |
| Server diagnostics | Read-only Docker API monitoring (no env/mounts/logs/control), opt-in read-only systemd unit metadata with bounded subprocess calls, and explicit HTTP/HTTPS/TCP service health checks with no redirects or discovery |
| Fleet operations | Availability states (online/delayed/disconnected/unreachable/unknown/disabled/revoked), deterministic alerting with duration/hysteresis/cooldown/dedup/ack/silence/maintenance, cross-host evidence-based correlation surfaced in the investigation, capacity reports, multi-host evidence bundles, per-host remote investigation (metric chart, anomalies, timeline anchoring, before/during/after comparison, step and timed replay, verified evidence export), negotiated clock quality, optional bounded webhook notifications, and an authenticated management endpoint for typed benchmark submission/cancellation with the local-owner grant still mandatory |
| CLI | `inventory`, `snapshot`, `metrics`, `collectors`, `smart` for standalone use; full agent and collector administration workflows with machine-readable output |
| Tests | Integration tests, including a real-TLS multi-host simulation covering enrollment, rejection, isolation, duplicates, revocation, restart recovery, bounded offline spooling and alert firing/recovery |
| CPU diagnostics | Topology view (packages, cores, siblings, NUMA, offline CPUs), idle-state residency, thermal-throttle counters, kernel vulnerability-mitigation status, reported thermal trip points |
| Device explorers | Hierarchical PCI and USB trees with drivers, classes, link speeds, topology and declared power |
| Metric inspector | Per-sensor detail with source, unit, availability, age, session statistics, history chart, favorite/hide, reset, clipboard copy and sound alert creation |
| CPU | Inventory, topology, caches, flags, per-logical-processor utilization, observed frequency, advertised/configured/base frequency limits kept distinct, energy-performance preference and choices, load average, context switches/interrupts |
| Memory | `MemAvailable`-based usage, cache/reclaimable accounting, anonymous/slab, huge pages, page-fault rates, swap activity and per-swap-area inventory/usage, PSI pressure, zram/zswap, per-NUMA-node memory with distance matrix and CPU lists, SMBIOS module slot/bank/part-number inventory, EDAC ECC error counters and capability state when the kernel exposes them |
| Storage | Block-device inventory, partitions and mounts, filesystem byte and inode capacity with mount-state health and deterministic change events, diskstats activity with fixed 512-byte sector semantics, latency and utilization, manual read-only SMART/NVMe health |
| Network | Interface inventory, link state/speed/MTU, deterministic state-change events into the incident timeline, delta-based throughput, negotiated-speed utilization, errors and drops; no packet contents or addresses |
| Sensors | hwmon and thermal-zone discovery, read-only thermal cooling-device state, unit normalization, negative values, plausibility checks, kernel-reported max/critical temperature limits linked to stable ids, topology-based stable identities with legacy-favorite compatibility, collapsible device groups, min/max/avg, favorites and hiding |
| Graphics | DRM/PCI inventory, AMD/Intel hwmon telemetry, NVIDIA NVML telemetry with a conservative no-wake policy, encoder/decoder engine utilization, hardware-reported throttle reasons, power/thermal limits and ECC counters when the vendor interface exposes them |
| Devices | PCI inventory (class, driver, NUMA, IOMMU group, PCIe link, AER error counters, link width/speed change events) and USB inventory (topology, class, speed, power) with deterministic connection/removal, speed and driver-change events; manual refresh for hotplug |
| Power | Battery/AC state, optional battery chemistry, deterministic charge/discharge and AC-transition history, estimates clearly labeled, RAPL domains with wraparound-safe average power |
| Processes | Read-only `/proc` monitor, searchable/sortable, virtualized rows, per-core CPU scale |
| Sampling | Central worker, monotonic timing, newest-snapshot slot with replacement counters, per-collector freshness and independent cadences (fast telemetry vs slow diagnostics), pause/resume, configurable interval |
| Charts | Live multi-series line/area charts drawn with GPUI canvas, interactive crosshair and nearest-sample inspection with exact timestamps and values, multi-series tooltip, min/max markers, zoom, pan, freeze and reset; gaps are not interpolated |
| History | Bounded in-memory ring buffers with time-windowed charts; optional SQLite recording through a dedicated writer thread, profile ownership lock, versioned schema, batching, interrupted-session recovery, streaming exports and collision-safe file publication |
| Benchmarks | CPU integer/float/FNV-1a/SHA-256, memory copy/latency, sequential and random 4 KiB storage with latency percentiles (p50/p95/p99), Zstandard compression/decompression with round-trip verification; explicit start, progress, cancellation, aggregate memory limits, persisted results reloaded after restart, CSV/JSON export |
| Reports | Text, JSON, CSV and self-contained HTML with default redaction, HTML escaping and CSV formula-injection guards |
| Anomaly detection | Bounded rolling baselines with mean/variance, EMA, median/MAD, robust z-scores, percentile baselines, abrupt-change and trend detection, hysteresis, minimum duration, cooldown and recovery; metric-specific profiles and explicit missing/stale/counter-reset handling |
| Operating baselines | Context keys separate idle/CPU/GPU/memory/storage workloads, AC/battery power, thermal saturation and startup/resume; suspend/resume and sensitivity changes invalidate baselines instead of mixing conditions |
| Incident investigation | Unified evidence-bearing timeline, conservative event merging, incident grouping, severity/status filters, keyboard-focusable incident cards, historical correlations, evidence-linked diagnoses, synchronized multi-metric chart cursors, replay controls, benchmark before/during/after telemetry windows and a deterministic local assistant |
| Evidence bundles | Versioned, bounded, SHA-256-checked JSON/Zstandard bundles with privacy redaction, strict import validation, text/JSON/CSV/HTML rendering and offline inspection |
| Replay | Deterministic synthetic/recorded telemetry replay with seeking, speed, pause/resume, incident navigation, anomaly re-run, detector-configuration comparison and regression scenarios |
| Hardware topology | Unified CPU package/core/thread, NUMA, cache, memory-module, PCI/PCIe, USB, GPU, storage, network, battery and sensor graph with parent relationships only where the kernel reports them; capability matrix and bounded JSON export |
| Hardware health | Evidence-based CPU, GPU, memory, storage, battery, network, sensor and collector profiles with explicit measured/derived/estimated/hardware-reported provenance, missing measurements and limits; persisted longitudinal profiles and conservative comparison |
| Performance reports | Benchmark environment capture, structured telemetry-window links, compatible-run comparison, environment-difference reporting, exact telemetry window statistics and text/CSV/HTML/JSON exports |
| Percentile semantics | Exact nearest-rank bucket percentiles from retained raw samples, bounded rebuild p95, and explicitly unavailable continuous p95 |
| CLI | `inventory`, `snapshot`, `metrics`, `collectors`, `smart`, `configuration capture/list/show/diff` reusing the same collectors as the GUI |
| Tests | 1059 automated tests (846 library + 144 binary + 69 integration), including GPUI TestAppContext entity tests, a real-TLS multi-host simulation and CLI backup/support workflows, covering parsers, calculations, CPU/memory diagnostics, storage lifecycle and migration, recording ownership, IME input handling, export safety, SMART, PCIe AER/link changes and USB trees, reports, alerts, notifications, benchmarks, interactive charts, accessibility labels and keyboard incident-card activation, benchmark telemetry window charts, UI state, localization, anomaly statistics, incident merging, evidence bundles, replay determinism, topology construction, health profiling/history comparison, hwmon and cooling-device limits, battery chemistry and charge-state events, EDAC ECC counters, swap-area inventory, SMBIOS memory-module inventory, CPU frequency capability parsing, GPU engine utilization, throttle reasons, power/thermal limits and ECC counters, NUMA distance/CPU topology, filesystem byte/inode capacity, network utilization and USB/filesystem state-change events, local inference validation and investigation workflows |

> **1.0.0-rc.1 status:** this is the production-readiness and reliability-engineering release candidate on Linux. The
> completion matrix in [docs/milestone-checklist.md](docs/milestone-checklist.md) records every
> gate with its evidence, and [docs/release-readiness-1.0.0-rc.1.md](docs/release-readiness-1.0.0-rc.1.md)
> distinguishes locally verified capabilities from pending owner/external acceptance.
> `main` now carries the 1.2.0 development version, which is not a release; see [CHANGELOG.md](CHANGELOG.md).
> Distributed monitoring is optional: the standalone desktop
> application remains fully usable without a collector. Statistical anomalies are relative to
> configured baselines, not hardware safety limits; correlations are temporal, not causal;
> health states are evidence summaries, not failure predictions. No language-model runtime is
> bundled: the local assistant is deterministic and evidence-grounded. Screen-reader output,
> real input-method-engine behavior and the `MinimizeToTray` window call remain documented
> platform blockers, not claimed as completed verification.

## Distributed monitoring (optional)

HardwareScope can collect telemetry from multiple authorized Linux machines without a cloud
service:

```bash
# Collector
hardwarescope-collector init --data-dir collector-data
hardwarescope-collector enrollment create --config collector-data/collector.json
hardwarescope-collector run --config collector-data/collector.json

# Agent on each monitored host
hardwarescope-agent enroll --config agent.json --token 'hs_enroll_…' --name web-1
hardwarescope-agent run --config agent.json
```

The desktop Infrastructure workspace opens the collector database read-only. Agents are
headless, read-only and connect outbound; the collector never sends them commands. See
[docs/distributed-monitoring.md](docs/distributed-monitoring.md),
[docs/telemetry-protocol.md](docs/telemetry-protocol.md),
[docs/agent-collector-security.md](docs/agent-collector-security.md),
[docs/agent-deployment.md](docs/agent-deployment.md),
[docs/docker-systemd-monitoring.md](docs/docker-systemd-monitoring.md),
[docs/service-health-monitoring.md](docs/service-health-monitoring.md),
[docs/fleet-alerting.md](docs/fleet-alerting.md) and
[docs/infrastructure-evidence.md](docs/infrastructure-evidence.md) and
[docs/collector-high-availability.md](docs/collector-high-availability.md),
[docs/multi-machine-ha-acceptance.md](docs/multi-machine-ha-acceptance.md) and
[docs/remote-benchmarks.md](docs/remote-benchmarks.md).

## Firmware interoperability (optional)

HardwareScope implements the FirmwareScope Exchange Contract v1 independently in Rust. It
validates and imports metadata-only firmware research documents, exports real read-only
hardware observations, and keeps observation domains (`physical_hardware_observation`,
`virtual_machine_configuration`, `synthetic_fixture`, `analyst_interpretation`, ...) strictly
separate. Contract fixtures come from FirmwareScope commit `665fcae` with recorded SHA-256
provenance. See [docs/firmware-interoperability.md](docs/firmware-interoperability.md).

```bash
hardwarescope exchange capabilities
hardwarescope exchange export --kind platform --output observation.json
hardwarescope exchange validate observation.json --json
hardwarescope exchange legacy --file legacy.json --output converted.json
```

## Not implemented / explicitly deferred

These are documented limitations, not hidden placeholders:

- Windows, macOS and FreeBSD collectors.
- Real input-method-engine behavior and screen-reader output verification: the GPUI test
  harness exposes neither an IME engine nor the accesskit tree, and automating the personal
  desktop is out of scope. `EntityInputHandler`, roles, labels and UTF-16 handling are
  implemented and tested.
- The `MinimizeToTray` window call: `TestPlatform` does not implement `Window::minimize_window`;
  the decision and state are tested through a command seam.
- Live NVIDIA telemetry while the discrete GPU is runtime-suspended (the no-wake policy is
  preserved; the dGPU is never initialized for development verification).
- Root-only SMART attributes.
- Automatic hotplug events (device inventory refresh is conservative and periodic).
- Public installers or binary distributions (project licensing remains undecided).
- A bundled local language model. The assistant is deterministic and grounded in existing
  evidence, with an optional adapter for a user-supplied local executable; HardwareScope
  neither ships nor downloads a model or inference runtime.
- Automatic aggregate maintenance during recording. Multi-resolution aggregates are rebuilt
  explicitly from the History workspace on a background worker.
- Cryptographic signing of evidence bundles. SHA-256 detects payload corruption or tampering
  but does not prove origin.
- Accessibility-standard conformance (keyboard traversal and labels exist; no conformance is
  claimed).

See [docs/roadmap.md](docs/roadmap.md) for the longer-term direction.

## Supported platforms

| Platform | Status |
| --- | --- |
| Linux (Ubuntu/Debian-compatible, Wayland or X11) | Supported and verified |
| Other Linux distributions | Expected to work; not individually verified |
| Windows, macOS, FreeBSD | Not implemented |

## Hardware vendor support

| Vendor | Inventory | Live telemetry | Notes |
| --- | --- | --- | --- |
| AMD CPU | `/proc/cpuinfo`, sysfs topology | `/proc/stat`, cpufreq | `k10temp` temperatures appear through hwmon |
| Intel CPU | Same | Same | `coretemp` temperatures appear through hwmon |
| AMD GPU | DRM/PCI | `amdgpu` hwmon, `gpu_busy_percent`, VRAM info | Metrics vary by driver |
| Intel GPU | DRM/PCI | `i915`/`xe` hwmon, GT frequency where exposed | Metrics vary by driver |
| NVIDIA GPU | DRM/PCI | NVML | Skipped while the GPU is runtime-suspended (conservative default) |
| NVMe/SATA/USB storage | `/sys/class/block` | `/proc/diskstats`, SMART/NVMe via `smartctl`/`nvme` | Health needs permission on most systems |
| Battery/AC | power-supply | power-supply | Multiple batteries supported |

## Sensor availability semantics

Every metric carries one of these states. Only `available` has a numeric value.

| State | Meaning |
| --- | --- |
| `available` | A finite value was read successfully |
| `unsupported` | The platform/driver does not expose this measurement |
| `permission_restricted` | The interface exists but cannot be read without privileges |
| `temporarily_unavailable` | The interface exists but could not be read this time |
| `stale` | The last value is older than the acceptable freshness window |
| `device_disconnected` | The device disappeared |
| `invalid_reading` | Malformed or physically implausible data was rejected |
| `not_sampled` | No sample yet |
| `disabled` | Disabled by the user |

## Technology stack

- Rust 2024 edition, pinned to the toolchain required by GPUI (`rust-toolchain.toml`).
- GPUI 0.3.0 for the native, GPU-accelerated interface.
- `rusqlite` (bundled SQLite) for opt-in local history.
- `nvml-wrapper` for documented NVIDIA telemetry.
- `sysinfo` only for mounted-filesystem capacity enumeration.
- `serde`, `thiserror`, `tracing`, `clap`, `csv`, `directories`, `zstd` (compression benchmark).

## Architecture

```mermaid
flowchart LR
    OS["/proc, /sys, hwmon, DRM, powercap, DMI, NVML<br/>(read-only)"] --> COL["Linux collectors"]
    COL --> MOD["Inventory & Snapshot models"]
    MOD --> ENG["Sampling engine<br/>(one worker thread)"]
    ENG --> Q["Bounded snapshot channel"]
    Q --> UI["GPUI workspace"]
    MOD --> HIST["Bounded history buffers"]
    HIST --> UI
    MOD --> DB["SQLite<br/>opt-in recording"]
    MOD --> REP["Reports<br/>text / JSON / CSV / HTML"]
    MOD --> CLI["Headless CLI"]
    BEN["Benchmark engine<br/>explicit + cancellable"] --> UI
    BEN --> DB
```

Collectors never touch GPU state, never write to hardware interfaces, and never run on the UI
thread. The UI consumes structured snapshots only.

## Repository structure

```
.
├── AGENTS.md                  Permanent engineering rules
├── Cargo.toml / Cargo.lock     Reproducible Rust build
├── rust-toolchain.toml         Pinned official GPUI toolchain
├── locales/                   English and Romanian UI strings
├── src/
│   ├── main.rs                GUI entry point and CLI dispatch
│   ├── app.rs                 GPUI state, lifecycle, sampling integration
│   ├── cli.rs                 Headless commands reusing collectors
│   ├── ui/                    Theme, reusable components, pages
│   ├── model/                 Availability, units, metrics, snapshots
│   ├── platform/linux/        Read-only Linux collectors
│   ├── inventory.rs           Inventory assembly and Sampler
│   ├── sampling.rs            Background sampling engine
│   ├── history.rs             Ring buffers, statistics, downsampling
│   ├── storage.rs             SQLite schema, recordings, results
│   ├── report.rs              Report generation and sanitization
│   ├── benchmark.rs           Bounded benchmark workloads
│   ├── alerts.rs              Threshold rules with hysteresis
│   ├── config.rs              Validated persisted settings
│   ├── i18n.rs                Localization loader
│   ├── metrics.rs             Snapshot flattening
│   └── ui_state.rs            Pure, tested interface state
└── docs/                      Architecture, collectors, testing, privacy, ...
```

## Prerequisites

- Linux with Rust installed through rustup. `rust-toolchain.toml` selects the exact toolchain.
- Native GPUI build dependencies (Debian/Ubuntu names):

```bash
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libwayland-dev libvulkan-dev libfontconfig-dev libssl-dev cmake
```

`clang` is not required on this project's verified toolchain. A Vulkan-capable driver is
required at runtime for GPUI rendering.

## Build and run

```bash
# Debug build and launch
cargo run

# Release build and launch
cargo build --release
./target/release/hardwarescope

# Formatting, lints and tests
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Build concurrency is intentionally modest in constrained environments:

```bash
CARGO_BUILD_JOBS=4 cargo build
```

## Headless CLI

```bash
hardwarescope inventory            # sanitized hardware inventory
hardwarescope inventory --json
hardwarescope snapshot --count 2   # real metrics after two samples
hardwarescope metrics
hardwarescope collectors          # which read-only interfaces exist
hardwarescope replay --scenario sustained_cpu_overload --compare
hardwarescope replay --scenario multiple_incidents --json
hardwarescope evidence path/to/evidence.hseb --format html
```

The CLI uses the same collectors as the GUI; it starts no server and makes no network calls.

## Configuration and local data

Settings and the optional database live in the XDG configuration directory
(`~/.config/hardwarescope` by default, resolved through the `directories` crate). Set
`HARDWARESCOPE_PROFILE_DIR` to use an isolated profile (tests and portable runs do this).
Recordings are opt-in. The database uses WAL mode; `-wal`/`-shm` files are gitignored.

## History and recording

- Live charts use bounded in-memory ring buffers (default 900 points per metric).
- Recording to SQLite starts only from the History page.
- Samples are batched in transactions; the schema is versioned through `PRAGMA user_version`.
- A session left active by a crash is marked `interrupted` on the next start.
- Retention deletes old, non-active sessions; deleting a session is always an explicit action.
- A 60 s aggregate resolution is maintained continuously by SQLite triggers while recording.
  Finer or coarser resolutions (10 s, 5 min) can be rebuilt explicitly on a background worker.
  Min/max/mean and sample/missing counts are preserved continuously; exact bounded p95 is
  restored by an explicit rebuild. Raw samples are never replaced.
- No writes occur during ordinary monitoring when recording is disabled.

## Benchmark methodology

All benchmarks require an explicit click, run with bounded limits and can be cancelled.

| Workload | Method |
| --- | --- |
| CPU integer | Deterministic xorshift/multiply loop, `black_box`-protected |
| CPU floating point | Dependent `sqrt`/multiply-add loop |
| CPU FNV-1a | Non-cryptographic FNV-1a over a fixed block |
| CPU SHA-256 | Cryptographic SHA-256 over a fixed block |
| Memory copy | Fixed-size allocated buffers, repeated `copy_from_slice` |
| Memory latency | Deterministic shuffled pointer chase over a bounded working set |
| Storage sequential | Unique file created with `create_new`, synchronized writes, buffered reads, exact file cleanup |

Results record workload, parameters, duration, thread count, CPU model, application version and
notes. No universal score is fabricated. Storage benchmarks never open a raw block device and
never overwrite an existing file. See [docs/benchmarking.md](docs/benchmarking.md).

## Privacy

HardwareScope collects no telemetry, has no accounts and performs no network access. It never
reads credentials, environment dumps, browser data or process command lines. Reports redact
identifying data by default: serial numbers, GPU UUIDs, machine IDs, hostnames, usernames,
MAC/IP addresses, Wi-Fi names, personal paths and command lines. Evidence bundles apply the
same path/identifier redaction by default and are validated as untrusted data on import; they
cannot execute commands or change configuration. See
[docs/privacy-security.md](docs/privacy-security.md).

## Read-only hardware access guarantee

HardwareScope reads hardware state and never writes it. It does not overclock, undervolt,
control fans, change power/thermal limits, governors, firmware, MSRs, PCI configuration, kernel
modules, partitions or network settings. It never runs as root or requests elevation. If a
metric requires privileges, it is reported as `permission_restricted`.

Limitations: some kernel interfaces are privileged (for example RAPL `energy_uj` on many
systems); those readings are simply unavailable. NVML queries can keep an already-awake GPU
awake, which is why suspended GPUs are skipped by default.

## Troubleshooting

| Symptom | Cause / action |
| --- | --- |
| Window does not open | Verify a Wayland or X11 session and Vulkan drivers; run from a terminal to see logs |
| Build fails on a GPUI API | Ensure `rust-toolchain.toml` is honored (`rustup show`) |
| Temperatures missing | The hwmon driver may not be loaded; HardwareScope does not load kernel modules |
| RAPL power unavailable | `energy_uj` is often root-only; HardwareScope does not request elevation |
| NVIDIA telemetry unavailable | The GPU is runtime-suspended (by design) or NVML is not installed |
| SMART health unavailable | Most drives require root for SMART; HardwareScope reports `permission_restricted` and never requests elevation |

## Known limitations

- Real-hardware verification was performed on one AMD/NVIDIA laptop; other vendors are
  covered by fixture tests only.
- Storage-device activity intentionally excludes partitions and stacked devices to avoid double
  counting; per-partition activity is not shown.
- SMART/NVMe health is queried manually per drive. On most systems the kernel restricts the
  required commands to root, so the result is often `permission_restricted`; no elevation path
  exists.
- USB hotplug is reflected after an explicit device-inventory refresh, not by a udev watcher.
- The native directory chooser depends on the desktop's XDG file-chooser portal; a validated
  path fallback is not yet exposed.
- Storage benchmarks use only a directory the user explicitly selects and confirms; `/tmp` is
  labeled as memory-backed when it is tmpfs.
- Battery health and remaining time are estimates derived from kernel values.
- The system theme is resolved from `GTK_THEME`/`COLORFGBG` with a dark fallback, because no
  reliable portal-independent query is used yet.
- GPU marketing names are not invented from PCI IDs; adapters are shown factually.
- GUI rendering is verified by startup smoke tests and manual visual inspection, not automated
  pixel tests.
- Anomaly profiles are statistical heuristics. They do not encode vendor thermal, voltage or
  power specifications, and a detected deviation is not a diagnosis.
- Historical correlation reports association with explicit lag and sampling limitations. It does
  not establish causation.
- Replay is deterministic over supplied telemetry, but it cannot reconstruct data that was not
  recorded. Synthetic scenarios are labelled and are not physical measurements.
- Evidence-bundle integrity is a SHA-256 payload check, not a signature or attestation of the
  producing machine.

## Roadmap

See [docs/roadmap.md](docs/roadmap.md): GPU benchmarks with defensible methodology, richer
recording browser, customizable dashboard, chart inspection, accessibility audit, and
additional platforms.

## Third-party components

GPUI and the Rust crates listed in `Cargo.lock` are used under their respective licenses. System
fonts are loaded at runtime and not redistributed. See
[docs/third-party-components.md](docs/third-party-components.md).

## Licensing

The project license decision is **pending**. No `LICENSE` file is included and no license is
declared in `Cargo.toml`, so no project license is granted by default. Third-party components
retain their own licenses.
