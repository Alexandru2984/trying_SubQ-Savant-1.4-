# Milestone checklist

HardwareScope **0.6.0** on `main`. This is the single completion matrix: every gate is
marked with its actual status and the evidence that supports it. Version remains 0.6.0.

## Project state

| Item | Value |
| --- | --- |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Toolchain | Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0) |
| GUI | GPUI 0.3.0 + gpui_platform 0.3.0 |
| Latest verified code commit | `9ed5d99` |
| Latest verified CI run | `49669674982` (passed) |
| Local suite at that commit | 367 tests: 297 library + 68 binary + 2 integration, zero failures |

## Gate matrix

Status: **Done**, **Done with documented limit**, **Blocked** (platform), **Open**.

| Gate | Status | Evidence | Remaining limitation |
| --- | --- | --- | --- |
| EntityInputHandler / IME | Done with documented limit | `src/input_handler.rs`; UTF-16 helpers in `src/text.rs`; GPUI test `ime_text_replacement_uses_utf16_offsets` (replacement, selection, bounds, composition, commit, cancel) | No real input-method engine in the test environment |
| Real text bounds + focus registration | Done | Shaped line stored during paint; `ElementInputHandler` registered via `Window::handle_input` for search and workspace rename | Bounds cover the field, not per-glyph candidate placement for rename |
| GPU compute + transfer | Done with documented limit | `gpu-compute` feature; vector-add validated against CPU on llvmpipe (software) and AMD iGPU (physical, `max_error=0`); transfer H2D 13.9 / D2H 16.4 / copy 6.7 GiB/s; integrated into benchmark engine/UI; CI runs the software correctness step | No NVIDIA telemetry or workload (GPU runtime-suspended and never initialized); integrated-GPU transfer rates are not PCIe claims; no gaming FPS or universal score |
| Benchmark laboratory | Done | Suites, CPU scaling analysis and bar charts, memory read/write, latency sweep, separate random storage read/write, compatibility-aware comparison, opt-in telemetry correlation with markers | Compression/GPU telemetry correlation only through existing recording infrastructure |
| Recording lifecycle and metadata | Done with documented limit | Schema v5 description; `start_session_with_metadata`, `rename_session`; inline name/description editor; export-before-delete; generation-based history worker; A/B statistics table; GPUI tests for rename and export-before-delete | D-Bus menu minimize call cannot run in TestPlatform |
| Historical analysis | Done | Session OPEN, metric selection, interactive chart, exact summary and range statistics, comparison selection, CSV/JSON/HTML raw comparison exports with independent validation | Very long sessions are bounded by `max_points` query budget |
| Hardware snapshots | Done | Versioned validated format, bounded import, comparison engine, SQLite persistence, workspace save/import/rename/describe/compare/export/delete; GPUI tests | Snapshot export uses the selected export directory |
| Profile backup / isolated restore | Done | Consistent SQLite online backup, versioned SHA-256 manifest, bounded validation, active-profile refusal, Settings UI with native chooser, GPUI workflow test | Restore target is a new sibling directory by design |
| Diagnostic Center | Done | Typed evidence-based rules, duration/hysteresis/cooldown/stale handling, native workspace, 11 engine tests + GPUI filter/ack test | No automatic repair, by design |
| Tray | Done with documented limit | ksni 0.3.9 service; SNI name owned at runtime; D-Bus `dbusmenu.Event(2,"clicked")` delivered `Pause` then `Resume`; menu callbacks unit-tested | `MinimizeToTray` window call cannot run in TestPlatform (it panics); menu click delivery through a real tray host is verified only at the D-Bus level |
| Compact window | Done | Second GPUI window sharing the app entity; GPUI test opens and closes it, main window remains alive | No always-on-top option |
| Hotplug / rediscovery | Done | Conservative 5-minute background inventory refresh, single-flight, GPUI test | No udev watcher |
| Workspace profiles | Done | Six templates, create/rename/duplicate/select/delete, persisted cards/devices/window/density; GPUI test | - |
| Command palette | Done | Ctrl+K, real actions, keyboard navigation, GPUI test | - |
| SVG navigation icons | Done | 15 original line icons, embedded AssetSource, asset test | - |
| Keyboard traversal | Done with documented limit | `focusable` + `tab_stop` on navigation/buttons/chips, Tab/Shift-Tab, Enter/Space activation; GPUI test `tab_traversal_activates_navigation` | Screen-reader output not verified |
| Reusable text input | Done with documented limit | Unicode, cursor, selection, Home/End, clipboard, IME handler; applied to search, workspace rename, session/snapshot rename | Applied to session/snapshot rename via inline editor only |
| Graphical restart acceptance | Done | GPUI test persists preferences/workspace/alert/suite/snapshot/recording and reopens a second window from the same isolated profile; CLI process restart test in `tests/restart_acceptance.rs` | GUI test reopens in-process, the CLI test restarts a real process |
| Module splitting | Done | `app.rs` 3487 (+ `app/gpui_tests.rs` 1291), `pages.rs` 1131 with submodules monitoring 1155, memory/storage/sensors 1300, benchmarks 812, diagnostics 387, history/settings 900, processes 525; `page_helpers.rs` 177 | Further splitting is possible but no longer required for maintainability |
| Alerts and notifications | Done with documented limit | Rules with hysteresis/duration/cooldown, enable/disable/delete, acknowledgment, opt-in desktop notifications; GPUI test | No per-rule device/metric editor |
| Process history | Done | Bounded `ProcessHistoryStore` (PID + start time identity), pin/unpin UI, GPUI test | - |
| Verification | Done | `fmt`, `clippy -D warnings`, 343 tests, docs with `-D warnings`, release build, native startup, CI green on `bfffc79` | See accepted blockers |

All remaining gates are the platform blockers below; there is no open testable
implementation work recorded in this matrix.

## Accepted platform blockers

1. **Screen-reader output** cannot be asserted: accesskit roles/labels are attached, but the GPUI
   0.3.0 test harness exposes no accessibility-tree assertion API or screen-reader bridge, and
   driving Orca on the personal desktop is desktop automation, which is prohibited. No
   accessibility-standard conformance is claimed.
2. **Real IME engine behavior** cannot be exercised: `EntityInputHandler` is implemented and
   tested with simulated composition/commit/cancel calls, but the GPUI test harness has no IME
   input simulation (`PlatformInput` carries keyboard/mouse events only) and no input-method
   engine exists in the environment.
3. **`MinimizeToTray` window call** cannot run in `TestPlatform`, which does not implement
   `minimize_window` and panics. The decision logic is covered by `TrayEffect` tests, and the
   real handler is now also tested with no windows open
   (`minimize_to_tray_effect_is_dispatchable_without_a_window`). The action is opt-in and never
   triggers on ordinary close.

## Safety invariants

- Read-only hardware access; no root, setuid helpers, kernel modules, udev changes, overclocking,
  fan/power/thermal control, firmware writes, raw memory or block-device access.
- The suspended NVIDIA GPU is never initialized during development verification.
- No telemetry upload, accounts or cloud services.
- Project licensing remains undecided; no license was chosen and no installer is published.

## Recovery instructions

1. Read `AGENTS.md` and this matrix.
2. Check `git status`; never discard uncommitted work.
3. Remaining work is limited to the accepted blockers above or a new milestone. Run the full
   suite before declaring any further release.

## Latest checkpoint

- `6fa023e`: compact window now exposes its shared `Entity<HardwareScopeApp>`; a GPUI test
  asserts the same entity id and that state changed through the main window is visible through
  the compact window's handle.
- `b3c3f90`: application shell (sidebar, search field, top/status bars, `Render`) split into
  `app/shell.rs`; `app.rs` is 3319 lines.
- `54a8a89`: analysis panel and command palette split into `ui/pages/analysis.rs`;
  `ui/pages.rs` is 794 lines.
- CI on all three commits passed.

## Latest checkpoint

- `b2a938d`: derived metric values and formatting split into `ui/pages/derived.rs`;
  `ui/pages.rs` is now 652 lines (from 6276 at the start of the split series). CI passed
  (run `49665081942`).
- Remaining documented blockers are unchanged: screen-reader output, real input-method-engine
  IME behavior, and the `MinimizeToTray` window call in `TestPlatform`. These require new GPUI
  test infrastructure or desktop automation, both outside the permitted scope.

## Final module split

- `ui/pages.rs` is now 166 lines: page dispatch and shared panel/chart helpers.
  Page groups live in `ui/pages/{monitoring, memory_storage_sensors, processes, benchmarks,
  diagnostics, analysis, history_reports_settings, storage_system, derived}.rs`.
- `app.rs` is 3319 lines, with the window shell in `app/shell.rs` and GPUI tests in
  `app/gpui_tests.rs`.
- CI passed on `b04ad93` (run `49666356213`).

## Latest checkpoint

- `9ed5d99`: user-defined recording names in the recording configuration; the recording
  start now uses the application's configured database path. CI passed (run `49669674982`).
- Module split is complete: `ui/pages.rs` is 166 lines (page dispatch and shared helpers) with
  page groups in nine submodules; `app.rs` is 3319 lines with `app/shell.rs` and
  `app/gpui_tests.rs`.
- No testable implementation gap is recorded as open. The remaining items are the platform
  blockers below.

## 0.6.0 verification

- Version: `0.6.0` (`Cargo.toml`).
- Local suite: 410 tests (334 library + 74 binary + 2 integration), zero failures.
- `cargo fmt --check`, Clippy (default and `gpu-compute`), `cargo doc` with `-D warnings`,
  Release build and native startup (430 ms to first telemetry) passed on the 0.6.0 tree.
- GPU tests: 6 passed, 2 intentionally ignored (physical adapter required).
- Bounded three-minute ordinary-monitoring soak on an isolated profile:

| Measurement | 0.5 baseline | 0.6.0 |
| --- | --- | --- |
| CPU average / peak | 0.91 % / 3 % | 1.07 % / 3 % |
| RSS first / steady | ~198 MiB | 197.8 / 198.7 MiB |
| Threads | 53 | 54 |
| Descriptors | 78 | 79 |
| Disk writes / database growth | 0 B | 0 B |

The extra thread and descriptor are consistent with the inotify hotplug monitor. A single
bounded run supports neither an optimization nor a regression claim.
- 0.6.0 additions: cgroup v2 metrics, process tree and I/O rates, event-driven discovery,
  storage-controller and SMBIOS memory-device inventory, frequency residency, power/thermal
  history, analytics range statistics and timeline, sensor source inspector, benchmark
  variability, alert sensor bindings.
