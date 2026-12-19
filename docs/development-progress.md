# Development progress checkpoint

## Milestone

- Target: **HardwareScope 0.8.0** — native hardware diagnostics and benchmarking suite.
- Baseline: verified 0.7.0 at `16b9671`.
- Current tree: committed 0.8.0 implementation on `main` at `b0f6f94`.
- Previous good commit: `16b9671` (0.7.0).

## Implemented for 0.8.0

- Unified topology graph and capability matrix (`src/topology.rs`) from kernel-reported
  CPU/NUMA/cache/PCI/USB/GPU/storage/network/battery/sensor relationships.
- Dedicated GPUI Topology workspace with search, filters, expandable tree,
  details, capability matrix, JSON export and health panel.
- Evidence-based health profiles (`src/health.rs`) with explicit provenance,
  missing measurements, limitations and no composite score or failure prediction.
- hwmon temperature max/critical limits, optional battery chemistry and NVML
  availability surfaced in Topology capability/details and Health evidence.
- Optional user-supplied local inference command adapter behind the grounded
  draft validator, with bounded request/output, timeout, cancellation,
  process-group cleanup and explicit configuration in the Investigation UI.
- Keyboard-focusable Topology tree rows with button roles, labels and
  Enter/Space activation.
- EDAC memory-controller/DIMM ECC counters with capability, metric, Topology and
  Health integration; overlapping domains are reported separately.
- CPU energy-performance preference/choices and distinct advertised,
  configured, base and available frequency limits, with Topology capabilities
  and Health evidence.
- GPU encoder/decoder engine utilization when NVML reports it, explicit
  unsupported/not-sampled states otherwise, and Topology/Health/Metrics
  integration.
- Network interface appearance/disappearance, link-state, speed and MTU change
  events from inventory refreshes, integrated into the incident timeline and
  Network health evidence.
- NVML GPU throttle reasons with explicit unsupported states, unknown-bit
  preservation and Topology/Health/Metrics integration.
- Deterministic USB appearance/disappearance, speed and driver-change events
  from inventory refreshes, with a USB health component.
- Filesystem byte/inode capacity and mount-state health, deterministic
  mount/type/capacity events, path redaction and Topology nodes under their
  block devices.
- NUMA distance matrix and CPU-list parsing from sysfs, Topology links and
  Health evidence; node meminfo parsing now accepts `Node N MemTotal`.
- Deterministic battery charge/discharge, AC-transition and presence events,
  with AC context marked as correlation rather than cause.
- NVML GPU power limits and thermal thresholds with explicit unsupported states,
  metrics, health evidence and Topology capabilities.
- Negotiated-speed network utilization in metrics, Health and Topology, using
  the busiest direction and keeping missing speed unsupported.
- SMBIOS memory-module bank locator and part number in Topology and Health
  module-availability evidence; serial numbers and asset tags remain unretained.
- PCIe AER counter parsing, Topology details/capability and a non-predictive
  PCIe Health component with explicit unsupported/permission states.
- PCIe link width/speed change events and degraded-link evidence, with dynamic
  link changes explicitly treated as possible power management.
- Per-swap-area inventory/usage from `/proc/swaps`, with Topology nodes,
  `memory.swap` capability and Health evidence; device rows are not conflated
  with aggregate swap counters.
- NVML GPU ECC mode and volatile/aggregate corrected/uncorrected counters with
  pending-retired-page evidence, explicit unsupported states and
  Metrics/Health/Topology integration.
- Read-only thermal cooling-device state with Topology nodes/capability, CPU
  Health evidence and bounded utilization metrics; no fan or policy writes.
- Keyboard-focusable Investigation incident cards with accessible labels and
  Enter/Space activation, verified by a GPUI interaction test.
- Benchmark before/during/after telemetry windows rendered in Investigation
  with exact statistics and three synchronized charts, opened from a benchmark
  result's telemetry link and verified by a GPUI test.
- SQLite schema v8: `health_profiles` and `benchmark_telemetry`; existing
  recordings, incidents and aggregates remain compatible.
- Benchmark environment capture, full-run boundaries and structured telemetry links.
- Comparative performance reports (`src/perf.rs`) with compatibility checks,
  environment differences, exact telemetry-window statistics and text/CSV/HTML/JSON.
- Benchmark results link into the Investigation workspace when telemetry exists.
- Evidence bundle v2 with domain-separated section hashes, manifest digest,
  canonicalization id and legacy v1 import.
- Exact per-bucket nearest-rank percentile queries from retained raw samples.
- Anomaly events, diagnostics, correlations, power/thermal context changes,
  collector failures and hotplug now feed the incident timeline.

## Active development task

Final 0.8.0 verification and release preparation:

1. Run full formatting, check, Clippy, tests, GPU-feature check, docs, release build
   and package verification.
2. Commit and push, then verify the GitHub Actions result.
3. Record final test counts, CI run and package hash in the checkpoint/milestone.
4. Generate the local release archive; do not publish it.

## Key files

- `src/topology.rs`, `src/health.rs`, `src/perf.rs`
- `src/anomaly.rs`, `src/baseline.rs`, `src/incident.rs`, `src/investigation.rs`
- `src/evidence.rs`, `src/replay.rs`, `src/assistant.rs`, `src/storage.rs`
- `src/app.rs`, `src/app/gpui_tests.rs`, `src/cli.rs`
- `src/ui/pages/topology.rs`, `src/ui/pages/investigation.rs`,
  `src/ui/pages/benchmarks.rs`, `src/ui/pages/analysis.rs`
- `src/ui_state.rs`, `src/ui/assets.rs`, `src/ui/pages.rs`
- `locales/en.json`, `locales/ro.json`
- `docs/topology.md`, `docs/hardware-health.md`, `docs/performance-reports.md`

## Architectural decisions

- Topology is a bounded graph of existing inventory/snapshot data; the UI never reads sysfs.
- Missing parent or channel relationships are omitted, never inferred from counts.
- Health states are ordered evidence summaries, not a score. Overall state is the maximum
  component state; `Attention` is not a failure claim.
- SMART-derived fields stay hardware-reported; battery health stays estimated.
- Health payloads are validated before persistence and on load.
- Benchmark comparisons reuse `bench_suite::compare_runs`; environment differences are
  reported separately and never silently normalized.
- Telemetry links are structured rows, not free-text notes.
- Evidence v2 uses established SHA-256 with domain separation and explicit section names;
  this is integrity, not authentication.
- Continuous aggregates maintain 60 s min/max/mean/counts; exact p95 remains a rebuild or
  raw-sample query.
- No ML or language-model runtime was added.

## Verified results

```text
cargo test --locked
  library:     524 passed, 0 failed
  binary:       83 passed, 0 failed
  integration:   5 passed, 0 failed
  total:       612 passed, 0 failed

cargo clippy --locked --all-targets -- -D warnings   passed
GitHub Actions CI                                  passed on b0f6f94 (run 50388942639)
```

The 0.7.0 baseline had 508 tests. This tree adds 104 tests.

## Outstanding issues

- Final 0.8.0 release archive and package hash are generated after this checkpoint commit.
- Continuous p95 is unavailable; exact p95 is per-bucket or rebuild-based.
- Memory-channel mapping and some vendor telemetry remain unavailable because the kernel
  does not expose them through current collectors.
- Evidence hashes are not signatures.
- A bundled local model runtime is blocked pending an owner decision on model, weights,
  license, runtime and distribution; `assistant.local_runtime` is explicitly `Unsupported`.
- Screen-reader output, real IME behavior and `MinimizeToTray` remain platform blockers.
- Licensing remains an owner decision; no public release is authorized.

## Next concrete steps

1. `cargo fmt --all -- --check`
2. `cargo clippy --locked --all-targets -- -D warnings`
3. `cargo test --locked`
4. `cargo check --locked --features gpu-compute --all-targets`
5. `cargo test --locked --features gpu-compute --lib gpu_compute`
6. `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps`
7. `cargo build --release --locked && cargo package --locked`
8. Commit, push, verify CI, package the local archive.

## Acceptance criteria still open

- Remote CI for the 0.8.0 commit.
- Final package/archive verification and recorded hashes.
- Final documentation consistency pass after CI.
