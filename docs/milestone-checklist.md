# Milestone checklist

Current milestone: **HardwareScope 0.8.0** on `main`.
Baseline: verified 0.7.0 at `16b9671`.

The recovery checkpoint is [`development-progress.md`](development-progress.md).
Superseded 0.7.0 details remain in Git history.

## Project state

| Item | Value |
| --- | --- |
| Version | `0.8.0` (`Cargo.toml`, `Cargo.lock`) |
| Schema | SQLite `user_version = 8` |
| Toolchain | Rust 1.100.0, edition 2024 |
| GUI | GPUI 0.3.0 + gpui_platform 0.3.0 |
| Platform | Linux (Wayland/X11) |
| Local suite | 611 tests: 524 library, 82 binary, 5 integration; zero failures |
| Lints | `cargo clippy --all-targets -D warnings` passed |
| CI | GitHub Actions run `50388942639` passed on `b0f6f94` (Linux build and tests, 5m00s) |

## 0.8.0 gates

| Gate | Status | Evidence | Limitation |
| --- | --- | --- | --- |
| Advanced topology discovery | Done | `src/topology.rs`: CPU package/core/logical hierarchy, NUMA, caches, memory modules, PCI/PCIe parents, USB parents, GPUs, storage, network, battery, sensor chips; no inferred links; 11 tests | Kernel does not expose every physical relationship |
| Capability reporting | Done | `HardwareCapability` matrix with supported/unavailable/unsupported/permission/stale/not-detected states in Topology workspace | Some collectors have no availability field of their own |
| CPU diagnostics | Done with documented limit | Existing topology, idle, throttle, vulnerability, thermal, frequency, powercap data surfaced through topology/health; health evidence distinguishes reported/derived/estimated | No new MSR, vendor-specific or effective-frequency access |
| Memory diagnostics | Done with documented limit | Existing MemAvailable, PSI, swap, faults, huge pages, NUMA, zram/zswap plus topology memory modules and health evidence | ECC capability/error counters are not exposed by current collectors |
| GPU diagnostics | Done with documented limit | Existing AMD/Intel sysfs and conservative NVIDIA NVML telemetry; per-adapter health evidence; topology joins GPUs to PCI only when ids match | No fabricated cross-vendor engine metrics |
| Storage health | Done | Existing bounded SMART/NVMe queries plus evidence-based storage health, latency/utilization and persisted profiles; no destructive operations | SMART is manual and often permission-restricted |
| Battery/power diagnostics | Done with documented limit | Existing power-supply telemetry, estimated health, AC state, powercap; health evidence keeps measured/estimated separate | No automated charge-limit or power-plan changes |
| Network/USB inspection | Done | Existing net-dev counters and USB topology; hotplug enters incident timeline | No traffic capture or external network scanning |
| Native benchmark framework | Done | Existing bounded CPU/memory/storage/compression/optional-GPU workloads with warm-up, repeats, variability, cancellation and persistence; 0.8 adds environment capture and run boundaries | No external proprietary scoring compatibility |
| Benchmark safety controls | Done | Explicit start, duration/thread/memory/file limits, free-space checks, cancellation, owned-file cleanup, optional telemetry | No prolonged stress test was run during development |
| Benchmark/telemetry correlation | Done | `BenchmarkTelemetryLink`, marker boundaries, persisted `benchmark_telemetry`, Investigation entry point, exact window statistics | Warm-up boundary remains optional |
| Performance history/reports | Done | `src/perf.rs`: compatibility-aware comparison, environment differences, variability limitations, telemetry summaries, text/CSV/HTML/JSON | Comparative UI still uses existing result list |
| Multi-resolution aggregation | Done with documented limit | Continuous 60 s trigger maintenance; explicit rebuilds for 10 s/60 s/5 min; duplicate UPSERT recomputation; bounded p95 | Exact p95 cannot be maintained from min/max/mean |
| Percentile semantics | Done | Exact nearest-rank `bucket_percentile` from raw samples; bounded rebuild p95; continuous p95 explicitly unavailable | Raw samples must be retained |
| Evidence bundle integrity | Done | Version 2 domain-separated per-section SHA-256, manifest digest, canonicalization id, legacy v1 import, tampering tests | Integrity is not authentication |
| Hardware health profiles | Done | `src/health.rs`, schema v8 persistence, component evidence/provenance/missing/limits, conservative profile comparison, Topology health panel | No failure prediction or composite score |
| GPUI compatibility | Done with documented limit | Existing GPUI 0.3.0 architecture preserved; new Topology page; keyboard-accessible Investigation incident cards with GPUI interaction tests; platform blockers remain classified in the 0.7.0 matrix history | Screen reader, real IME and `MinimizeToTray` cannot be verified here |
| Local AI diagnostics | Blocked on owner decision | Deterministic evidence-grounded assistant, draft validator and optional command adapter; `assistant.local_runtime` is explicitly `Unsupported` | Bundled model/runtime, weights, license and distribution require owner approval; no weights are downloaded |
| GUI integration | Done | Topology workspace, health panel, benchmark telemetry links, comparative HTML/text exports, Investigation preservation | Some deep diagnostics remain on their existing pages |
| Documentation/version | Done | Version 0.8.0, README, CHANGELOG, architecture, topology, health, performance, storage, evidence, replay and local-AI docs | Final package hash recorded after packaging |
| Packaging | Pending | Local release build/package planned in this milestone | No public release will be published |

## Preserved platform blockers

1. Screen-reader output cannot be asserted because GPUI 0.3.0 exposes no
   accessibility-tree assertion API or screen-reader bridge.
2. Real IME-engine behavior cannot be exercised in the test harness.
   `EntityInputHandler` and UTF-16 handling are implemented and tested.
3. `MinimizeToTray` cannot run in `TestPlatform`; decision logic is tested.

These are upstream/platform limitations, not claimed successes.

## Safety invariants

- Read-only hardware access; no root, setuid, capabilities, kernel modules or
  udev changes.
- No hardware control, firmware writes, raw memory/block access, overclocking or
  fan/power/thermal changes.
- Benchmarks are explicit, bounded and cancellable; no prolonged stress run was
  started without owner authorization.
- No telemetry upload, accounts, cloud services or network monitoring.
- Imported evidence is bounded pure data and cannot execute commands.
- Licensing remains undecided; no license was selected and no public release was
  published.

## Verification commands

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo check --locked --features gpu-compute --all-targets
cargo test --locked --features gpu-compute --lib gpu_compute
cargo run --locked -- collectors
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps
cargo build --release --locked
cargo package --locked
```

## Recovery

1. Read `AGENTS.md` and `docs/development-progress.md`.
2. Check `git status`; preserve uncommitted work.
3. Run focused tests, then the full suite.
4. Continue from the checkpoint's active task and acceptance criteria.
