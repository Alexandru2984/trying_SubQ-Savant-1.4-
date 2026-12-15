# Implementation report

## Project state

| Item | Value |
| --- | --- |
| Application | HardwareScope **0.3.0** |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Starting commit | `2c5ba04` |
| Verified code commit | `9e84f76` (`Release HardwareScope 0.3.0`) |
| CI | Run `49445729366` for `9e84f76`: **passed** |
| Working tree | Clean after the final push |
| Toolchain | Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0) |
| GUI stack | GPUI 0.3.0, gpui_platform 0.3.0 (Wayland/X11) |
| Build configuration | Debug for tests; release with thin LTO and 4 codegen units |

This is an incremental continuation of 0.2.0. The architecture, repository and verified GPUI
foundation were preserved.

## Confirmed defects corrected

| Area | Defect | Correction | Regression coverage |
| --- | --- | --- | --- |
| Sampling reconfiguration | Changing the interval recreated the engine, detaching the recording | `SetConfig` command reconfigures the running worker in place | `recording_continues_when_the_ui_never_reads` (reconfigures mid-recording) |
| Inventory refresh | Collection ran synchronously on the GUI thread | Worker thread, one request at a time, result applied in `poll`, joined on shutdown | Compile-level ownership; destination/inventory tests |
| SMART subprocess | Reader joins and child termination were not bounded | Own process group, group-only kill, timeout, cancellation, bounded output, bounded reader joins | `tool_timeout_kills_the_owned_process_group`, `tool_cancellation_is_honored`, `bounded_output_discards_the_excess`, `successful_tool_output_is_captured` |
| Profile ownership | Secondary instances could write settings/history | Read-only database, persistence refused, recording and deletion blocked, benchmark results not stored | `read_only_connections_cannot_write`, `only_one_owner_per_profile`, GPUI `secondary_instance_does_not_persist_settings` |
| Multi-GPU overview | First GPU could be a suspended dGPU, making all GPU cards look unavailable | Remembered selection, fallback to first adapter with telemetry, valid zero preserved, per-GPU charts, suspended badge | `gpu_selection_prefers_remembered_then_available_telemetry`, `zero_utilization_is_telemetry_but_all_none_is_not`, GPUI GPU selection test |

## New capabilities

- **Configurable overview**: add/remove/reorder/pin cards, compact or comfortable density,
  30 s-1 h chart window, restore defaults, persisted layout.
- **Time-correct charts**: x positions use real measured timestamps; peak-preserving
  downsampling; missing samples break the line; bounded per-metric and aggregate history;
  resizing keeps recent points and statistics.
- **Collapsible sensor groups** with persisted expansion state and expand/collapse all.
- **Native directory selection** through GPUI's platform file-chooser API (XDG portal on
  Linux) for storage benchmarks, reports and recording exports, with a visible destination and
  no silent fallback to `/tmp`.
- **Destination classification**: filesystem, mount point, device, available capacity,
  memory-backed (tmpfs/ramfs) and network-backed warnings before storage benchmarks.
- **Benchmark result management**: results reload from SQLite after restart, CSV/JSON export,
  explicit two-step deletion.
- **Real GPUI interaction tests** using the official `test-support` feature and
  `TestAppContext`.
- PCI/USB summaries in diagnostic reports.

## Verification

### Automated tests

| Suite | Executed | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| Library | 194 | 194 | 0 | 0 |
| Binary (4 unit + 11 GPUI interaction) | 15 | 15 | 0 | 0 |
| **Total** | **209** | **209** | **0** | **0** |

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --all-targets -- -D warnings`: pass, no warnings.
- `cargo build --release`: pass.
- `cargo doc --no-deps` with `-D warnings`: pass.

### GPUI interaction tests

Implemented with `#[gpui::test]`, `TestAppContext::add_window_view`, debug selectors,
simulated clicks and simulated text input. They assert resulting entity state:

`navigation_click_changes_page`, `theme_and_language_clicks_update_state`,
`search_input_filters_sensors`, `favorite_sensor_click_updates_state`,
`benchmark_controls_update_configuration`, `alert_can_be_added_from_the_interface`,
`directory_chooser_sets_benchmark_destination`, `dashboard_layout_can_be_reordered_pinned_removed_and_restored`,
`gpu_selection_prefers_live_adapter_and_remembers_choice`, `sensor_groups_collapse_and_expand`,
`secondary_instance_does_not_persist_settings`.

Pixel-level visual quality is still assessed manually; no accessibility-standard compliance is
claimed.

### Real-hardware verification

On the development laptop (Ubuntu 26.04, Wayland, AMD Ryzen 9 9955HX, 30 GiB RAM, AMD iGPU +
suspended NVIDIA dGPU, two NVMe drives, battery):

- CPU topology and live utilization update from `/proc/stat`.
- Memory total/available/used matched `free -b` within sampling tolerance.
- hwmon temperatures and fans matched `sensors` closely (for example Tctl 50.125 vs 50.1 °C,
  NVMe 37.85 vs 37.9 °C, CPU fan 2800 vs 2820 RPM).
- PCI inventory: 45 devices, matching `lspci` (45); USB: 11 devices, matching `lsusb` (11).
- Storage activity and battery state are read successfully.
- The suspended NVIDIA GPU is not queried; the AMD iGPU provides telemetry.
- A real SMART query returns `permission_restricted` with smartctl's permission message and
  exit-status bit. No elevation is requested. SMART values were verified with JSON fixtures
  only, not with privileged real readings.

### Aborted command verification

Long-running benchmark runs are cancellable, and storage-benchmark cleanup verifies the inode
so a moved or substituted path is never removed (`cleanup_never_removes_a_replacement_file`,
`storage_cancellation_still_cleans_up`).

## Performance

Method: release binary, one GUI instance, 180 samples at one-second intervals after a
three-second warm-up (182-second window), reading `/proc/<pid>/stat`, `/proc/<pid>/status` and
`/proc/<pid>/io`.

| Measurement | 0.3.0 (3-minute run) |
| --- | --- |
| First telemetry sample | 421 ms |
| Initial sampling work | 54.7 ms |
| CPU average / peak | 1.02 % / 3.00 % of one core |
| RSS peak / steady (last 30 s) | 199.7 / 199.7 MiB |
| RSS growth after warm-up | +0.7 MiB over 177 s |
| Threads / descriptors | 52 / 78 |
| Disk writes during monitoring | 0 B (36,864 B once at startup) |

The 0.2.0 short run reported 1.12 % CPU and 198.8 MiB RSS over 8 seconds; the windows differ,
so these numbers are consistent but do not demonstrate an improvement. Threads and descriptors
include GPUI, the Vulkan driver and font caches; HardwareScope owns one sampling worker (plus a
recording writer and short-lived benchmark/export/SMART/inventory workers when active).

Paused-monitoring, recording-enabled, minimized and historical-query overhead were bounded by
design and covered by tests/bounds, but were not separately benchmarked in this run; that is a
measurement gap, not a claimed result.

## Remaining limitations

- SMART values require root on most systems; only the permission-restricted path is verified.
- NVIDIA live telemetry is skipped while the dGPU is suspended; Intel hardware is unverified.
- Chart hover inspection, metric-inspection panel, SVG icons, tray integration, compact window,
  desktop notifications, full IME text input, CPU idle/throttling diagnostics, automatic
  hotplug events and recorded-session chart browsing remain unimplemented.
- The directory chooser depends on the desktop's file-chooser portal.
- USB hotplug appears after an explicit inventory refresh.
- Battery health/remaining time are estimates; storage reads may include page cache.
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
| GPUI interaction tests only | `cargo test --bin hardwarescope` |

Executable path: `target/release/hardwarescope` (or `target/debug/hardwarescope`).
