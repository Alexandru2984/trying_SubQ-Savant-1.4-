# Milestone checklist

Recovery point for the 0.5.0 development effort. **0.5.0 is a partial milestone**: the matrix
below records exactly what is implemented and what remains.

## Project state

- Application: HardwareScope **0.5.0** (partial milestone)
- Branch: `main`
- Repository: `Alexandru2984/trying_SubQ-Savant-1.4-`
- Toolchain: Rust 1.100.0 (pinned, matching upstream GPUI 0.3.0)
- Starting commit: `1b459b8`
- Previous verified code commit: `bee5ffd` (CI `49450725825`, passed)

## Completion matrix

Status values: **Done**, **Partial**, **Not done**, **Blocked** (with a concrete blocker).

| Requirement | Status | Implementation / evidence | Remaining or blocker |
| --- | --- | --- | --- |
| Collector scheduling investigation | **Done** | `SamplingConfig::diagnostic_every`, cached idle/throttle/powercap state in `inventory.rs`, freshness flags, stale values not flattened (`metrics.rs`); cadence test; 3-minute measurement | - |
| Compression benchmarks | **Done** | `run_compression`, deterministic synthetic datasets, Zstandard round-trip verification, ratio and decompression throughput, bounded memory (`benchmark.rs`); tests | Only Zstd; LZ4/DEFLATE not added |
| Interactive chart inspection (crosshair, hover, nearest sample) | **Done** | `ui/charts.rs`, `ui_state.rs` chart state, `app.rs` event handling; GPUI test `chart_pointer_inspection_and_zoom_change_state` | Tooltip is a value row below the chart; no floating overlay |
| Chart zoom / pan / freeze | **Done** | Zoom/pan/freeze/reset controls per chart, clamped to the data range; pure range tests | Drag-to-select range not implemented |
| Metric inspector | **Done** (0.4.0) | `sensor_inspector` in `ui/pages.rs`; GPUI test | Chart hover integration missing |
| Workspace profiles | **Not done** | - | - |
| SVG navigation icons | **Not done** | Typographic markers remain | No icon assets |
| Complete native text input | **Not done** | Search supports typing/backspace through `on_key_down` | No selection, clipboard, IME |
| Command palette | **Not done** | - | - |
| Historical recording visualization | **Partial** | Storage query layer: bounded metric/time-range queries, exact summaries, peak-preserving bucket downsampling, schema v2 metric index, migration test (`storage.rs`, `history.rs`) | Recording-browser chart UI, metric selection and comparison are still pending |
| Historical recording comparison | **Not done** | - | - |
| Recording storage management | **Partial** | Database size, retention setting, explicit delete, streaming exports | No cleanup preview or export-before-delete flow |
| Hardware snapshots + comparison | **Not done** | - | - |
| Profile backup/restore | **Not done** | - | - |
| Diagnostic center | **Not done** | Threshold alerts and CPU diagnostics exist | No evidence-based observation center |
| Diagnostic rule engine | **Not done** | - | - |
| System pressure workspace | **Partial** | PSI memory pressure, CPU/I/O counters, load average are collected | No dedicated workspace or sustained-observation rules |
| Automatic hardware rediscovery | **Not done** | Explicit background inventory refresh exists | No udev event source or debouncing |
| Advanced alert configuration | **Partial** | Rules with threshold/hysteresis/duration/cooldown, enable/disable/delete, acknowledgment, opt-in notifications | No per-rule device/metric editor or active/resolved state |
| System tray | **Not done** | - | No tray dependency was added; GNOME exposes StatusNotifier only with desktop support. Ordinary window behavior is unchanged |
| Compact monitoring window | **Not done** | - | Would need a second GPUI window sharing the existing app entity/sampler |
| Process tree / details / pinned history | **Not done** | Flat virtualized read-only process list | - |
| Benchmark suites | **Not done** | - | - |
| Benchmark result explorer / comparison | **Partial** | Results reload after restart, CSV/JSON export, two-step delete | No compatibility-aware comparison UI |
| CPU multithread scaling suite | **Not done** | Multi-thread CPU workloads exist | No scaling analysis |
| Memory bandwidth / cache-latency curve | **Partial** | Copy and pointer-chase latency exist with aggregate memory limits | No working-set sweep or curve chart |
| Separate random read/write/mixed storage | **Partial** | Random 4 KiB mixed workload with latency percentiles | No separate read/write/mixed variants |
| Direct I/O | **Not done** | - | Requires alignment handling; no unsafe code added without need |
| Benchmark telemetry correlation | **Not done** | - | - |
| GPU compute backend | **Partial (correctness only)** | Optional `gpu-compute` feature using the already-present `wgpu 31.0.1`; bounded vector-add fixture on the explicitly selected llvmpipe software Vulkan adapter, output compared with the CPU reference (`max_error=0`). The suspended NVIDIA GPU is never selected or initialized. | No physical-GPU workload, transfer benchmark or performance claim. Adapter selection is software-only. |
| Restart-and-reopen acceptance | **Not done** | Settings/SQLite round-trip tests exist | No process-restart workflow test |
| End-to-end recording workflow | **Partial** | Storage/export tests with 1200 synthetic rows | No chart inspection in the automated workflow |
| End-to-end benchmark workflow | **Partial** | Benchmark correctness/cancellation and persistence tests | No suite or restart comparison workflow |
| Accessibility review | **Not done** | Basic focus and keyboard search only | No audit; no compliance claimed |

## Already completed before 0.5.0 (carried over)

CPU topology/idle/throttle/vulnerability diagnostics, expanded memory diagnostics, PCI/USB
hierarchies, metric inspector, random storage workload with latency percentiles, alert
notifications and acknowledgment, source split (`ui/cpu_views.rs`, `ui/device_tree.rs`),
native directory selection, configurable dashboard, sensor groups, multi-GPU selection,
profile ownership and recording reliability.

## Verification in this milestone

- 244 automated tests: 220 library + 24 binary (15 GPUI interaction tests), zero failed,
  zero ignored.
- Formatting, Clippy with warnings denied, release build, native startup: verified.
- Real hardware: CPU topology, idle states, memory, AMD iGPU, sensors, battery, storage,
  network, PCI (45 = `lspci` 45), USB (11 = `lsusb` 11). SMART is permission-restricted without
  root; the suspended NVIDIA GPU is not queried.
- Performance: recorded in `docs/implementation-report.md`; the figures predate the
  interactive chart addition, whose interaction overhead was not separately measured.
- CI: run `49536790580` on `eb8a84a` passed; run `49548820697` on `b58d51c` passed.

## Key decisions

- Slow diagnostics (idle states, throttle counters, powercap) now use an independent cadence
  (every 5 ticks) with cached values marked **not fresh** and excluded from new recordings.
- Compression uses one maintained library (Zstandard) with verified round trips rather than
  custom codecs.
- No GPU compute backend was added merely to claim a feature; no GPU performance is claimed.
- Project licensing remains undecided.

## Recovery instructions

1. Read this matrix and `AGENTS.md`.
2. Check `git status`; never discard uncommitted work.
3. Continue with the first **Not done** mandatory gate, beginning with interactive chart
   inspection or workspace profiles.
4. Run the full suite before declaring any further milestone complete.

## CI recovery

- `de95a8a` (deterministic recording test): CI run `49553183761` passed.

## 0.5.0 continuation - reviewed findings

- **HS-15 active deletion**: `Storage::delete_session` returns `Deleted`, `NotFound` or
  `ProtectedActive`; active sessions and their samples are untouched. Regression tests.
- **HS-16 timestamps**: checked `u64` -> SQLite `i64` conversion, rejected inverted ranges,
  rejected negative stored timestamps in reads. Tests for 0, ordinary, maximum, out-of-range,
  single-timestamp and inverted ranges.
- **HS-17 point budget**: strict `max_points` output (at most two points per bucket, exact
  endpoints when budget remains); budgets 0, 1, 2, 3, 4, 7, 100 and 1000 tested.
- **HS-19 range statistics**: `metric_summary_range` with exact counts/min/max/mean for an
  inclusive interval; missing values counted separately.
- **HS-20 redundant index**: `EXPLAIN QUERY PLAN` shows the primary-key index already serves
  historical range queries; migration v3 drops the duplicate index atomically. Version 1
  databases migrate to v3 with data preserved.
- Latest local suite: 247 tests (223 library + 24 binary), all passing.

## 0.5.0 continuation - second batch

- **HS-18 gap fidelity**: mixed buckets now emit an explicit missing marker in addition to real min/max; bucket count derives from a strict three-point budget. Tests for mixed buckets and gaps.
- **HS-21 session listing**: bounded `sessions_page` with escaped search, status filter, stable newest-first ordering and total count; tests for pagination, literal `%`, filters and clamped limits.
- **HS-22 duplicate observations**: explicit `ON CONFLICT ... DO UPDATE` upsert (no delete/reinsert); submitted observations are distinguished from distinct stored rows and `RecordingStatus::stored_rows` records the latter after close. Regression test.
- Latest local suite: 254 tests (230 library + 24 binary), all passing.

## 0.5.0 continuation - history workspace

- **HS-23 query cancellation**: one bounded background History worker; generation-based obsolete-result rejection; a single deferred request replaces rapid clicks. Deterministic `obsolete_history_results_are_rejected` test.
- **Native History analysis**: session OPEN action, metric chips from the stored session, interactive historical chart reusing the Phase A component, exact per-metric summary (samples/valid/missing/min/max/mean), and two-session comparison with independent summaries. Queries use the read-only SQLite connection on a worker thread.
- Still missing from Phase B: recording metric selection before recording, raw CSV/JSON/HTML comparison exports, storage-management preview, restart acceptance.
- Latest suite: 255 tests (230 library + 25 binary), all passing.

## Latest continuation

- CI verified: `53d846b` run `49577259947` passed; `8885557` run `49578545514` passed.
- Automatic rediscovery implemented: conservative 5-minute background inventory refresh, single-flight, `inventory_is_rediscovered_automatically_without_overlap`.
- Tray investigation: `org.kde.StatusNotifierWatcher` and `org.freedesktop.Notifications` are present on this GNOME session; `ksni 0.3.9` (Unlicense, MSRV 1.80) is the candidate adapter. The D-Bus service and minimize-to-tray lifecycle are **not implemented** yet.
- Process history UI implemented (pin/unpin, bounded panel, GPUI test).

## Tray runtime verification (negative result)

- With `HARDWARESCOPE_ENABLE_TRAY=1`, `busctl --user list` showed `org.kde.StatusNotifierWatcher` owned by gnome-shell and three private `:1.x` names owned by hardwarescope, but **no** `org.kde.StatusNotifierItem-*` name after 8 seconds.
- No error was logged by ksni, so `spawn()` has not completed under the current `pollster::block_on` + parked-thread arrangement. The tray is therefore **not verified and likely nonfunctional**; it remains opt-in and degrades without affecting the application.
- Next step requires driving the ksni/zbus service with a compatible async executor instead of parking the thread.

## Tray runtime verification - resolved

- Using `ksni` with `default-features = false, features = ["async-io", "blocking"]` and `ksni::blocking::TrayMethods::spawn()` (instead of a parked `pollster` thread), the running application owned
  `org.kde.StatusNotifierItem-<pid>-1` on the GNOME session bus (verified with `busctl --user list` while `HARDWARESCOPE_ENABLE_TRAY=1`).
- Registration is runtime-verified. Menu action dispatch through the tray host was not clicked (no desktop automation), so only the action pipeline (GPUI test) and registration are evidenced.

## 0.5.0 reconciliation (actual code state)

Completed and locally verified (335 tests: 288 library + 45 binary + 2 integration):

- IME: `EntityInputHandler`, UTF-16 selection, real text bounds, focus registration,
  composition/commit/cancel, GPUI interaction test.
- GPU benchmark integration: vector-add and transfer workloads in the engine and UI, explicit
  software/physical adapter choice, CPU-reference validation, persistence/comparison/export
  through existing result infrastructure. Optional-feature CI execution is now added.
- Benchmark laboratory: suites, CPU scaling analysis, memory read/write, latency sweep,
  separate random storage read/write, compatibility-aware comparison, opt-in telemetry
  correlation with benchmark markers.
- Recordings: metadata schema v5, inline name/description editing, export-before-delete,
  generation-based historical queries, bounded series, range statistics.
- Snapshots: validated versioned format, comparison engine, SQLite persistence, workspace panel,
  sanitized TXT/JSON/HTML exports.
- Diagnostics: typed evidence-based rule engine and native Diagnostics workspace.
- Backup/restore: consistent SQLite backup, versioned SHA-256 manifest, bounded validation,
  active-profile refusal, Settings UI with native chooser.
- Workspaces, command palette, SVG navigation icons, reusable text input, graphical restart
  acceptance, tray registration (runtime verified), compact window.
- Module splits: `app/gpui_tests.rs`, `ui/page_helpers.rs`, `ui/pages/processes.rs`,
  `ui/pages/memory_storage_sensors.rs`.

Remaining or explicitly limited:

- Screen-reader output not verified; no accessibility conformity claimed.
- IME verified at the trait level, not with a real input-method engine.
- GPU workloads are correctness/transfer measurements; the physical run is on the AMD iGPU.
  The suspended NVIDIA GPU is never initialized.
- The benchmark-comparison GPUI selection test was removed as unreliable in the harness; the
  compatibility rule is covered by deterministic tests.
- Final CI result for the reconciliation commit is recorded by the latest GitHub Actions run.

## Latest verified state

- CI: `c8dbd94` run `49635871473` passed (also `8d3928c` run `49634476859`).
- Local suite: 337 tests (288 library + 47 binary + 2 integration), zero failures.
- Module split: `ui/pages.rs` reduced from 6276 to 2660 lines, with benchmark, history/settings and
  memory/storage/sensors pages in their own submodules; GPUI tests moved to `app/gpui_tests.rs`.
- Remaining documented limitations: screen-reader output and real IME engine behavior cannot be
  exercised without desktop automation; tray registration is runtime-verified but menu clicks
  are not simulated; GPU measurements distinguish software from physical adapters and are not
  a gaming or universal score.

## Final verified state

- CI: `b68b1ef` run `49640073570` passed (previous verified: `5ed1ecc`, `16e2363`, `c8dbd94`,
  `8d3928c`, `8f2c12a`).
- Local suite: 339 tests (289 library + 48 binary + 2 integration), zero failures.
- `ui/pages.rs`: 1511 lines after the verified splits.
- Recorded-session comparison selection is covered by a GPUI workflow test.
- Tray action effects are modeled and tested; `MinimizeToTray` window minimize cannot run in
  TestPlatform (documented), and real tray menu clicks are not simulated.
- Screen-reader and real input-method-engine verification remain impossible in this
  environment without desktop automation; documented, not claimed.
- CI: `b5f3e89` run `49642255768` passed (A/B recording statistics table; 341 local tests).

## Final reconciliation

- Latest verified code commit: `9063aa1`, CI run `49644945802` passed. Local suite: 343 tests
  (289 library + 51 binary + 2 integration), zero failures.
- Module sizes: `ui/pages.rs` 1131 lines, with monitoring, memory/storage/sensors, benchmarks,
  diagnostics and history/settings in separate submodules; `app.rs` 3487 with GPUI tests in
  `app/gpui_tests.rs`.
- Tray: registration is runtime-verified (`org.kde.StatusNotifierItem-<pid>-1` owned), menu
  callbacks are unit-tested (Open/Pause/MinimizeToTray/Exit, Resume after pause), and the action
  channel is GPUI-tested. Actual D-Bus menu dispatch was verified by invoking
  `com.canonical.dbusmenu.Event(2, "clicked", ...)` on the running service: the application
  received `TrayAction::Pause` and then `TrayAction::Resume` (logged).
- `MinimizeToTray` uses `Window::minimize_window`, which the GPUI TestPlatform does not
  implement (it panics); the decision is covered through `TrayEffect` instead.
- Screen-reader output and real input-method-engine IME behavior cannot be exercised without
  desktop automation, which is prohibited; accesskit roles/labels and the
  `EntityInputHandler` path are implemented and documented as not externally verified.
- GPU compute: correctness fixtures on software (llvmpipe) and physical (AMD iGPU) adapters;
  the suspended NVIDIA GPU is never initialized. No gaming-FPS or universal score is claimed.
