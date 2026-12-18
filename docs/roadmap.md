# Roadmap

HardwareScope prioritizes monitoring correctness, a coherent native interface and honest
availability reporting. The following items are deliberately deferred.

## Completed in 0.2.0

- SMART/NVMe health through explicit read-only `smartctl`/`nvme` queries.
- PCI and USB device inventory.
- Stable topology-based sensor identity with legacy favorite compatibility.
- Recording ownership, failure handling, streaming exports and collision-safe publication.

## Completed in 0.3.0

- Configurable overview layout with pinning, density and chart windows.
- Time-correct, peak-preserving live charts with bounded history.
- Collapsible sensor groups with persisted state.
- Native directory selection through the platform file-chooser portal, with destination
  classification and memory/network-backed warnings.
- Real GPUI interaction tests through the official test harness.
- Benchmark results reloaded after restart, exported and explicitly deletable.

## Completed in 0.4.0

- CPU topology, idle-state, throttle-counter, vulnerability and thermal-limit diagnostics.
- Expanded memory diagnostics (anonymous, slab, huge pages, faults, zram/zswap, NUMA).
- Hierarchical PCI and USB explorers.
- Sensor metric inspector with history, statistics, clipboard and alert creation.
- Random 4 KiB storage benchmark with latency percentiles.
- Optional local desktop notifications and alert acknowledgment.
- Source split of CPU views and device-tree helpers.
- Expanded real GPUI interaction tests.

## Completed in 0.6.0

- Process tree with parent IDs and per-process I/O rates; cgroup v2 memory, throttling, I/O and pressure.
- Event-driven device discovery through a bounded inotify monitor with debounce and a periodic fallback.
- Storage-controller and SMBIOS memory-device inventory, with explicit permission/unsupported states.
- Frequency residency, power-domain and battery history, and throttle evidence correlated with temperature and power.
- Analytics range statistics, a bounded searchable timeline, and sensor source/freshness inspection with chip filtering.
- Benchmark variability statistics, repeated suites and alert bindings to concrete sensors.
- Further module splits and a 30-minute ordinary-monitoring soak with a stable resource profile.

## Completed in 0.7.0

- Robust bounded anomaly detection with operating-context baselines and metric profiles.
- Unified evidence-bearing incident timeline with deduplication, filtering and persistence.
- Historical telemetry correlation and evidence-linked investigation diagnoses.
- Multi-resolution historical aggregates with explicit rebuilds and peak/gap preservation.
- Interactive Investigation workspace with multi-metric charts, replay and a grounded assistant.
- Portable evidence bundles with privacy redaction, integrity checks and offline inspection.
- Deterministic replay scenarios, detector comparison and CLI access.

## Near term


## Medium term

- GPU benchmark with a documented, controlled workload and defensible measurement methodology
  (no arbitrary animation frame rate).
- Recording browser with per-session charts, metric selection and retention controls.
- Alert configuration with editable thresholds and per-device rules.
- Accessibility audit: keyboard navigation for every page, focus rings, accessible names and
  text equivalents for charts.
- Full IME-aware text input for search and path fields.
- Printable HTML report layout.

## Long term

- Windows and macOS collectors, only with real platform verification.
- Optional hardware-specific plugins for vendor sensors that expose documented interfaces.
- Installer packaging after redistribution obligations and project licensing are resolved.

## Explicit non-goals

Cloud sync, accounts, remote agents, web dashboards, REST/GraphQL APIs, databases other than
local SQLite, kernel drivers, hardware control (fan/clock/voltage/power), automated stress
testing, benchmark leaderboards, telemetry or crash uploads.
