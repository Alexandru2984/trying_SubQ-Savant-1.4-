# Implementation report

## Project state

| Item | Value |
| --- | --- |
| Application | HardwareScope **0.5.0** (partial milestone) |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Starting commit | `1b459b8` |
| Verified code commit | `eb8a84a` (`Optimize collector cadence and add compression benchmark`) |
| CI | Run `49536790580` for `eb8a84a`: **passed** |
| Working tree | Clean after the final push |
| Toolchain | Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0) |
| GUI stack | GPUI 0.3.0, gpui_platform 0.3.0 (Wayland/X11) |
| Build configuration | Debug for tests; release with thin LTO and 4 codegen units |

**This milestone is not complete.** The full gate-by-gate status is in
`docs/milestone-checklist.md`. Implemented in 0.5.0: collector-cadence optimization,
Zstandard compression/decompression benchmarks and the interactive chart system (crosshair,
nearest-sample inspection, multi-series tooltips, axes, min/max markers, zoom, pan and freeze).
The remaining mandatory gates (workspace profiles, recorded-session charts/comparison,
hardware snapshots and comparison, diagnostic center, CPU scaling suite, benchmark suites,
compatibility-aware comparison, restart acceptance) are explicitly **not done** and are not
claimed here.

## Confirmed defects corrected

No new correctness defect was confirmed in 0.5.0. The 0.4.0 measurement showed increased CPU
use after expanding diagnostics; this was investigated and addressed by scheduling the slow
diagnostic collectors independently (see below).

## Implemented functionality

### Independent collector cadence

- `SamplingConfig::diagnostic_every` (default 5) controls idle-state, thermal-throttle and
  powercap collection.
- Their last values are preserved between ticks together with a collection timestamp and an
  explicit `diagnostics_fresh` flag.
- Cached values stay visible in the UI data model but are **not** flattened into new metric
  observations, so history and recordings cannot treat old readings as new measurements.
- Fast telemetry (CPU, memory, disk, network, sensors, battery) keeps its one-second cadence.
- Regression test `slow_diagnostics_are_cached_but_flagged_not_fresh` and metrics tests.

### Zstandard compression benchmark

- Deterministic synthetic datasets (structured records, highly compressible text,
  pseudorandom) generated in-process; no personal file is read.
- Compression at level 3 and decompression, with the decompressed output compared against the
  input every iteration.
- Reports input bytes, compression ratio, compression throughput, decompression throughput,
  iterations and a workload version.
- Memory budget covers input + compressed + decompressed buffers; fallible allocation and
  cancellation between iterations.
- Tests cover dataset determinism/compressibility and a millisecond-scale round-trip run.

### Carried from 0.4.0

CPU topology/idle/throttle/vulnerability/thermal diagnostics, expanded memory diagnostics,
hierarchical PCI/USB explorers, metric inspector, random storage benchmark with latency
percentiles, opt-in desktop notifications, alert acknowledgment, native directory selection,
configurable dashboard, sensor groups and multi-GPU selection.

## Completion matrix summary

| Gate | Status |
| --- | --- |
| Interactive chart inspection | **Done** (crosshair, nearest sample, tooltips, axes, min/max markers, gaps) |
| Chart zoom / pan / freeze | **Done** (button-driven, clamped; drag selection not implemented) |
| Workspace profiles | Not done |
| Historical recording visualization / comparison | Partial (bounded query layer and downsampling; no browser chart UI yet) |
| Hardware snapshots / comparison | Not done |
| Diagnostic center | Not done |
| Compression benchmarks | **Done** |
| CPU multi-thread scaling | Not done |
| Benchmark suites | Not done |
| Compatibility-aware comparison | Partial |
| Restart-and-reopen acceptance | Not done |
| Collector scheduling investigation | **Done** |

See `docs/milestone-checklist.md` for the complete matrix with reasons.

## GPU backend investigation

No GPU compute backend was added. GPUI's renderer is a presentation framework, not a compute
API, and adding a second GPU stack (for example a full `wgpu` dependency) solely for an optional
benchmark was judged outside the safe scope of this milestone. No adapter was initialized, no
shader was run, and **no GPU performance is claimed**. The existing policy of not waking the
suspended NVIDIA GPU was preserved. This remains an unresolved gate, not a verified feature.

## Direct I/O

Not implemented. No `O_DIRECT` workload was added, so no direct-I/O result exists and no
buffered result is relabeled as direct I/O.

## Recording, historical analysis, snapshots and diagnostics

- Recording: ownership, background writer, pause/resume, retention setting, streaming exports
  and explicit deletion exist. Graphical recorded-session analysis and comparison are not
  implemented.
- Hardware snapshots and comparison: not implemented.
- Diagnostics: CPU diagnostics, PSI pressure data, hardware-reported thermal limits and
  threshold alerts exist. A dedicated evidence-based diagnostic center is not implemented.

## Verification

### Automated tests

| Suite | Executed | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| Library | 220 | 220 | 0 | 0 |
| Binary (4 unit + 15 GPUI + 2 device-tree + 3 chart) | 24 | 24 | 0 | 0 |
| **Total** | **244** | **244** | **0** | **0** |

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --all-targets -- -D warnings`: pass, no warnings.
- `cargo build --release`: pass.
- Native GPUI window launch: verified.

### GPUI interaction tests

The same fourteen entity-level tests as in 0.4.0 (navigation, theme/language, search, favorites,
benchmark configuration, alerts, directory chooser, dashboard layout, GPU selection, sensor
groups, CPU topology, metric inspector, notifications, secondary-instance persistence).
The interactive chart test moves the pointer over the real dashboard chart, asserts the inspected timestamp and fraction, then exercises zoom and return-to-live controls.

### Restart-and-reopen acceptance

Not automated. Settings round-trip, SQLite persistence and in-process GPUI tests exist, but a
real process restart workflow was not established. This is a known verification gap, not a
pass.

### Real-hardware verification

On the development laptop (Ubuntu 26.04, Wayland, kernel 7.0.0-48, AMD Ryzen 9 9955HX, 30 GiB,
AMD iGPU + suspended NVIDIA dGPU, two NVMe drives, battery):

- CPU topology: 1 package, 16 cores, 32 logical processors; NUMA node 0.
- CPU idle states: real residency values from kernel counters (state 3 ≈ 95 % during the sample).
- Thermal-throttle counters: `unsupported` on this AMD platform, reported as such.
- Vulnerability statuses read from the kernel files also summarized by `lscpu`.
- Memory, hwmon sensors, fan speeds and battery matched independent sources in the 0.4.0 baseline.
- PCI: 45 devices, matching `lspci` (45). USB: 11 devices, matching `lsusb` (11).
- The suspended NVIDIA GPU is not queried; the AMD iGPU provides telemetry.
- SMART requires root and remains permission-restricted; no elevation is requested.

Not verified on real hardware: Intel CPUs/GPUs, live NVIDIA telemetry, GPU compute, SMART values.

## Performance

Method: release binary, one GUI instance, 180 samples at one-second intervals after a
three-second warm-up (182.6-second window), reading `/proc/<pid>/stat`,
`/proc/<pid>/status` and `/proc/<pid>/io`, with ordinary monitoring at the default
one-second interval.

| Measurement | 0.4.0 | 0.5.0 |
| --- | --- | --- |
| First telemetry sample | 441 ms | 439 ms |
| Initial sampling work | 113.2 ms | 100.2 ms |
| CPU average | 1.60 % of one core | 1.49 % of one core |
| CPU peak (1 s) | 3.00 % | 3.00 % |
| RSS peak / steady | 200.0 / 200.0 MiB | 199.3 / 198.6 MiB |
| RSS growth after warm-up | +0.9 MiB / 177 s | −0.2 MiB / 177 s |
| Threads / descriptors | 52 / 78 | 53 / 78 |
| Continuous disk writes | 0 B | 0 B (36,864 B once at startup) |

The 0.5.0 average is about 0.1 percentage point below the two 0.4.0 runs (1.63 % and 1.60 %),
consistent with collecting idle/throttle/powercap diagnostics every fifth tick. A single run
cannot establish statistical significance, so this is reported as a measurement, not a proven
optimization. Peak CPU, memory and thread counts are unchanged, memory does not grow over three
minutes, and no continuous disk writes occur. Threads and descriptors include GPUI, the Vulkan
driver and font caches; HardwareScope owns one sampling worker plus short-lived workers when
features are active.

## Database migrations

No schema change was introduced in 0.5.0; the SQLite schema remains version 1 and existing
recordings and benchmark results remain readable. No settings field was added in 0.5.0.
Migration testing from older versions therefore remains covered by the existing version checks
and is unchanged.

## Dependency changes

- Added `zstd` 0.14 (BSD-3-Clause), bringing `zstd-safe` and `zstd-sys`
  (BSD-3-Clause AND BSD-2-Clause). Used only by the compression benchmark.
- No other runtime dependency changed.

## Remaining blockers

- Several mandatory 0.5.0 gates are unfinished (see the matrix). They require substantial UI,
  persistence and test work rather than a technical impossibility.
- GPU compute: no compute backend was added; no GPU performance is claimed.
- Direct I/O: not implemented.
- Real SMART values require root.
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

## 0.5.0 reconciliation

At `9063aa1` the local suite measured 343 tests (289 library, 51 binary including 31 GPUI
interaction tests, 2 integration), all passing, with `cargo fmt --check` and Clippy
(`-D warnings`) clean. CI passed on `9063aa1` (run `49644945802`), including the optional
GPU compute correctness step on the software Vulkan adapter. Earlier verified runs in this
series include `49643591055` (`482ded3`), `49642255768` (`b5f3e89`), `49640073570`
(`b68b1ef`), `49638810402` (`5ed1ecc`), `49637492420` (`16e2363`), `49635871473`
(`c8dbd94`), `49634476859` (`8d3928c`) and `49627019605` (`8f2c12a`).

Module sizes after the verified splits: `app.rs` 3487 lines (+ `app/gpui_tests.rs` 1291),
`ui/pages.rs` 1131, `ui/pages/benchmarks.rs` 812, `ui/pages/diagnostics.rs` 387,
`ui/pages/history_reports_settings.rs` 900, `ui/pages/memory_storage_sensors.rs` 1300,
`ui/pages/monitoring.rs` 1155, `ui/pages/processes.rs` 525, `ui/page_helpers.rs` 177.

Implemented gates include IME/EntityInputHandler, GPU benchmark and transfer workloads,
memory/cache and separated storage workloads, benchmark suites, CPU scaling analysis,
compatible comparisons, telemetry correlation, recording metadata and export-before-delete,
hardware snapshots and comparison, Diagnostic Center, profile backup/restore, workspaces,
command palette, SVG icons, restart acceptance and module splitting.

Remaining limitations are tracked in `docs/milestone-checklist.md`: screen-reader output is
unverified, IME was exercised at the trait level only, GPU results distinguish software from
physical adapters but are not a gaming or universal performance score, and the project license
remains undecided.

## Final bounded performance measurement

Method: release build of the final code, one GUI instance, 180 one-second samples after a
three-second warm-up (181.7-second window), reading `/proc/<pid>/stat`,
`/proc/<pid>/status` and `/proc/<pid>/io`.

| Measurement | Value |
| --- | --- |
| First telemetry sample | 424 ms |
| Initial sampling work | 49.5 ms |
| CPU average / peak | 0.91 % / 3.00 % of one core |
| RSS peak / steady (last 30 s) | 201.0 / 194.8 MiB |
| RSS growth after warm-up | −6.0 MiB over 177 s (allocator returned memory; no upward growth) |
| Threads / descriptors | 53 / 78 |
| Continuous disk writes | 0 B (36,864 B once at startup) |

Across the 0.5.0 runs the average CPU stayed in the 0.9–1.6 % range of one core with a 3 %
peak; this run is the lowest observed, but run-to-run variance means no optimization is
claimed. Memory is bounded and does not grow over three minutes, and ordinary monitoring
produces no continuous disk writes. Threads and descriptors include GPUI, the Vulkan driver
and font caches. A finite run cannot prove the absence of memory leaks.

## Latest verified checkpoint

- Code commit `e6c7c3a`: CI run `49655124113` passed.
- Local suite: 344 tests (289 library + 53 binary + 2 integration), zero failures.
- Added since the previous checkpoint: benchmark comparison export (JSON/CSV with
  compatibility validation and a GPUI export-content test), and a fresh three-minute
  performance measurement (0.91 % average CPU, 3 % peak, 201.0 MiB peak RSS, no continuous
  disk writes).

Remaining documented limits are unchanged: screen-reader output, real input-method-engine
IME behavior, and the `MinimizeToTray` window call in `TestPlatform`.

## Final checkpoint

- Latest verified code commit: `9ed5d99`; CI run `49669674982` passed.
- Local suite: 348 tests (289 library + 57 binary + 2 integration), zero failures.
- Added since the previous checkpoint: tray decision/window-command seam, compact-window
  shared-entity assertion, alert metric editing, user-defined recording names, and further
  module splits (`ui/pages.rs` down to 166 lines).
- Remaining limitations are the documented platform blockers: screen-reader output, real
  input-method-engine IME behavior, and the `MinimizeToTray` window call in `TestPlatform`.
