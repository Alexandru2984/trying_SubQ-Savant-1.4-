# Milestone checklist

Recovery point for the 0.3.0 development effort. Resume from this file and the working tree.

## Project state

- Application: HardwareScope **0.3.0**
- Branch: `main`
- Repository: `Alexandru2984/trying_SubQ-Savant-1.4-`
- Toolchain: Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0)
- GUI: GPUI 0.3.0 + gpui_platform 0.3.0
- Starting commit for 0.3.0: `2c5ba04`
- Previous verified code commit: `41d72cc` (CI run `49439587524`, passed)

## Phase A - residual correctness: complete

- [x] **Recording continuity**: changing the sampling interval reconfigures the running engine (`SetConfig`) instead of recreating it. Recording stays attached. Covered by `recording_continues_when_the_ui_never_reads` (now reconfigures mid-recording).
- [x] **Background inventory refresh**: collection runs on a worker thread; repeated requests are refused; result applied in `poll`; worker joined on shutdown.
- [x] **SMART subprocess lifecycle**: own process group, timeout and cancellation kill only that group, bounded output, bounded reader joins (detached if a descendant holds a pipe), failed spawn reported. Tests cover timeout, cancellation, successful output and truncation.
- [x] **Profile ownership**: secondary instances open the database read-only and refuse settings persistence, recording changes and benchmark-history writes. GPUI test `secondary_instance_does_not_persist_settings`.
- [x] **Multi-GPU selection**: remembered PCI-based selection, fallback to the first adapter with telemetry, valid-zero distinction, per-GPU charts, runtime-suspended badge. Tests in `ui_state` and GPUI.

## Phase B - professional interface: partially complete

- [x] Configurable overview (add/remove/reorder/pin, density, chart window, restore defaults, persistence).
- [x] Time-based charts (real elapsed timestamps, peak-preserving downsampling, gaps preserved, bounded history, coherent resizing).
- [x] Collapsible sensor groups with persisted state and expand/collapse all.
- [x] Native directory selection through the XDG file-chooser portal (GPUI `prompt_for_paths`), with destination classification (filesystem, mount, device, capacity, memory/network-backed).
- [x] GPUI interaction test harness (official `test-support` feature, `TestAppContext`).
- [ ] Chart crosshair/hover inspection and dedicated metric-inspection panel.
- [ ] SVG navigation icons (typographic markers remain).
- [ ] Full text input (selection, clipboard, IME).
- [ ] Responsive visual audit across window sizes.

## Phase C - historical analysis and productivity: partial

- [x] Recording pause/resume, pagination, CSV/JSON streaming exports, explicit deletion.
- [x] Benchmark results reloaded from SQLite after restart, CSV/JSON export, explicit two-step deletion.
- [x] Alert rule add/enable/threshold adjustment/delete with bounded history.
- [ ] Opening a recorded session in interactive charts, session comparison, metric selection before recording.
- [ ] Alert acknowledgment and optional desktop notifications.
- [ ] Tray integration and compact monitoring window.

## Phase D - diagnostics and benchmarks: partial

- [x] Storage activity/inventory hierarchy summary, SMART health table, PCI/USB inventory and report inclusion.
- [x] SHA-256 and accurately named FNV-1a workloads (from 0.2.0).
- [ ] CPU idle-state/throttling/vulnerability diagnostics.
- [ ] Automatic hotplug events (explicit refresh only).
- [ ] Additional compression and random storage workloads.
- [ ] Benchmark compatibility-aware comparison UI.

## Phase E - verification

- [x] 209 automated tests: 194 library + 15 binary (11 GPUI interaction tests).
- [x] Formatting, Clippy with warnings denied, Release build.
- [x] Native GPUI startup smoke verification.
- [x] Real-hardware cross-checks (CPU, memory, sensors, battery, PCI, USB; SMART permission limitation).
- [x] Long-running performance measurement (3 minutes).
- [x] Final CI run for the pushed commit (run `49445729366`, passed).

## Deferred / blocked, with reasons

| Item | Reason |
| --- | --- |
| Real SMART values | Requires root; the application never requests elevation. Permission-restricted path verified. |
| NVIDIA live telemetry | Discrete GPU runtime-suspended; conservative policy intentionally skips it. |
| Chart hover | Requires per-chart pointer state; not completed in this milestone. |
| Tray / compact window / desktop notifications | Optional platform features not completed; no desktop settings were changed. |
| GPU benchmark | No defensible workload without extra compute infrastructure. |

## Key decisions

- Reconfigure the existing sampling engine instead of restarting it, to protect recording.
- One profile owner via `flock`; secondary instances are read-only for persistent state.
- Directory selection via the platform portal, never a silent temporary-directory substitution.
- GPUI interaction tests are real entity-level tests with simulated input, not selector-existence checks.
- Project license remains undecided.

## Recovery instructions

1. Read this file and `AGENTS.md`.
2. Check `git status`; keep uncommitted work.
3. Continue with the unchecked Phase C/D items or verify the final CI run.
