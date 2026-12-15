# Milestone checklist

Recovery point for the 0.4.0 development effort. Resume from this file and the working tree.

## Project state

- Application: HardwareScope **0.4.0**
- Branch: `main`
- Repository: `Alexandru2984/trying_SubQ-Savant-1.4-`
- Toolchain: Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0)
- GUI: GPUI 0.3.0 + gpui_platform 0.3.0
- Actual starting HEAD for 0.4.0: `f918359`
- Previously verified code commit: `9e84f76` (CI run `49445729366`, passed)

## Phase A - residual correctness: verified, no new defects

- [x] Recording continuity across sampling changes (`SetConfig` reconfigures in place).
- [x] Background inventory refresh with single-flight handling.
- [x] SMART subprocess lifecycle (timeout, cancellation, process group, bounded output).
- [x] Profile ownership: one `flock` owner; secondary instances read-only for persistent state.
- [x] Multi-GPU selection with remembered PCI-based choice.
- Existing regression tests for all of the above were preserved and pass.

## Phase B - diagnostics and hardware depth

- [x] CPU topology from sysfs (packages, cores, siblings, NUMA, offline CPUs, explicit core classes).
- [x] Interactive CPU topology view with selection and live per-CPU usage/frequency.
- [x] CPU idle-state collection with delta-based residency, hotplug/reset handling.
- [x] Thermal-throttle counters (kernel-exposed only; never inferred from frequency).
- [x] CPU vulnerability-mitigation status, preserved verbatim and classified for display.
- [x] Reported thermal trip points.
- [x] Memory diagnostics: anonymous, slab, huge pages, page-fault rates, zram, zswap, per-NUMA memory.
- [x] PCI parent-bridge hierarchy and tree rendering.
- [x] USB topology tree rendering.
- [x] Sensor metric inspector (details, chart, stats, favorite/hide, reset, clipboard, alert creation).

## Phase C - performance laboratory

- [x] Random 4 KiB storage workload on an owned file with synchronized writes.
- [x] Latency min/mean/p50/p95/p99/max with nearest-rank methodology.
- [x] Existing CPU (integer, float, FNV-1a, SHA-256), memory (copy, latency) and sequential storage workloads preserved.
- [ ] Compression/decompression workloads.
- [ ] Direct I/O storage evaluation.
- [ ] Multi-thread scaling suite.
- [ ] GPU compute backend.

## Phase D - productivity and interface

- [x] Desktop notifications for alerts (opt-in, local, tested).
- [x] Alert acknowledgment.
- [x] Native directory selection for benchmarks, reports and exports.
- [x] Destination classification (memory/network-backed warnings).
- [x] Source split: `ui/cpu_views.rs`, `ui/device_tree.rs`.
- [ ] Chart crosshair/hover inspection.
- [ ] Workspace profiles.
- [ ] Hardware snapshots and comparison.
- [ ] Diagnostic center with rule engine.
- [ ] Recorded-session charts and comparison.
- [ ] Command palette, tray, compact window, SVG icons, full IME text input.
- [ ] Accessibility audit.

## Phase E - verification

- [x] 229 automated tests: 209 library + 20 binary (14 GPUI interaction tests).
- [x] Formatting, Clippy with warnings denied.
- [x] Release build.
- [x] Native GPUI startup smoke verification.
- [x] Real-hardware verification (CPU, memory, sensors, PCI, USB, battery, storage).
- [x] Long-running performance measurement.
- [x] Final CI run for the pushed commit (run `49450725825`, passed).

## Deferred / blocked, with reasons

| Item | Reason |
| --- | --- |
| Real SMART values | Requires root; never requested. Permission-restricted path verified. |
| NVIDIA live telemetry | Discrete GPU runtime-suspended; conservative policy intentionally skips it. |
| GPU compute benchmark | No compatible compute backend was added; GPUI's renderer is not a benchmark API. Documented as deferred. |
| Chart hover / workspace profiles / snapshots / diagnostic center | Not completed in this milestone; listed for the next one. |
| Automatic hotplug | Explicit inventory refresh is used instead of a udev watcher. |

## Key decisions

- Keep the existing architecture and extend it rather than introducing a diagnostic service.
- Diagnostics are evidence-based: counters and kernel status are shown verbatim; frequency drops are not labeled throttling.
- Idle-state residency is averaged over processors with valid deltas to avoid double counting SMT siblings.
- PCI hierarchy is derived from canonical sysfs paths, not guessed from address arithmetic.
- Notifications are opt-in and local; no notification daemon is installed.
- Project licensing remains undecided.

## Recovery instructions

1. Read this file and `AGENTS.md`.
2. Check `git status`; never discard uncommitted work.
3. Continue with the unchecked Phase D items or verify the final CI run.
