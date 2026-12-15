# Implementation report

## Project state

| Item | Value |
| --- | --- |
| Application | HardwareScope **0.2.0** |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Starting commit | `6a216ce` |
| Final commit | Recorded by `git log` on `main`; this report is updated after the verified push |
| Working tree | Clean after the final push |
| Toolchain | Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0) |
| GUI stack | GPUI 0.3.0, gpui_platform 0.3.0 (Wayland/X11) |
| Build configuration | Debug for tests; release with thin LTO and 4 codegen units |

The 0.1.0 baseline was preserved; this is an incremental continuation, not a rewrite.

## Confirmed defects corrected

| ID | Defect | Correction | Regression coverage |
| --- | --- | --- | --- |
| HS-01 | Opening any database connection marked active recordings as interrupted | Recovery is now an explicit owner-only action; a `flock` profile lock establishes ownership; secondary instances open read-only | `interrupted_sessions_are_recovered_only_explicitly`, `read_only_connections_cannot_write`, `only_one_owner_per_profile`, `isolated_profiles_do_not_contend` |
| HS-02 | `flush()` dropped buffered samples before insertion; ingestion ignored recording errors | Buffer is cleared only after a successful transaction; recording moved to a writer thread with bounded queue, short busy timeout, bounded retries and a visible failed state | `failed_flush_keeps_buffered_samples`, `recording_write_failure_is_reported_and_session_interrupted`, `recording_service_writes_all_batches_and_reports_status` |
| HS-03 | Exports could overwrite existing files | Shared staging + no-clobber hard-link publication; reports and session exports use it | `repeated_exports_never_overwrite_each_other`, `concurrent_publication_produces_unique_files`, `failed_writer_leaves_no_partial_file`, `repeated_session_exports_are_never_overwritten` |
| HS-04 | Full channel discarded the **newest** snapshot, contrary to docs; slow UI could lose recording data | Newest-snapshot slot with replacement counter; recording fed by the sampling worker through its own bounded queue | `live_slot_keeps_the_newest_snapshot`, `recording_continues_when_the_ui_never_reads` |
| HS-05 | GPU/process lists became empty on unscheduled ticks, making devices appear to vanish | Last valid state preserved with timestamps and freshness flags; stale GPU data is not recorded as new | `slower_collectors_preserve_state_and_report_freshness`, `stale_gpu_state_is_not_flattened_as_a_new_observation` |
| HS-06 | Detached benchmark thread and background export could outlive the window | Owned handles are cancelled and joined on shutdown; benchmark disconnection is reported instead of showing a permanent running state | `pre_cancelled_benchmark_stops_quickly`, sampling shutdown test, storage/shutdown tests |
| HS-07 | Memory-latency working set ignored the second vector; allocation was infallible | Aggregate allocation is checked against limits and `MemAvailable`, allocation is fallible, unknown availability refuses to run | `aggregate_memory_budget_is_enforced_before_allocation`, `memory_budget_requires_available_information`, `failed_allocation_is_reported_not_panicked` |
| HS-08 | Session export loaded the whole recording into memory | Batched streaming reads; progressive CSV/JSON writes; cancellation; real progress counts | `streaming_export_is_batched_and_stoppable`, `session_export_streams_all_rows_in_both_formats`, `cancelled_session_export_publishes_nothing` |
| HS-09 | Fixed temporary settings filename; symlink and concurrency risks | Unique `create_new` temp file, `fsync`, atomic rename, no symlink following | `concurrent_saves_leave_valid_settings_and_no_temporary_files`, `failed_save_preserves_existing_settings`, `save_replaces_a_symlink_instead_of_writing_through_it` |
| HS-10 | Ticker requested a redraw every 400 ms unconditionally | Redraw only when snapshot, benchmark, export, recording or message state changed | Measured; see performance |

Additionally, benchmark cleanup now verifies the inode before deletion, so a moved or substituted pathname is never removed (`cleanup_never_removes_a_replacement_file`).

## New capabilities

- **SMART/NVMe health** (`smartctl -j -H -A -n standby,0`, `nvme smart-log` fallback) with
  bounded output, timeout, no elevation, exit-status bitmask interpretation, NVMe data-unit
  conversion, ATA attribute mapping for established IDs only, and explicit permission states.
- **PCI inventory**: class, driver, NUMA node, IOMMU group, current/max PCIe speed and width.
- **USB inventory**: topology, class, IDs, version, negotiated speed, driver, hub relation and
  declared maximum power; serial numbers are never read.
- **Stable sensor identity** from device topology with migration of legacy favorites.
- **SHA-256** benchmark; the former "hash" workload is accurately named FNV-1a.
- **CLI** `smart <device>` reusing the collector, plus PCI/USB counts in `inventory`.
- Profile ownership, decoupled recording, streaming exports and collision-safe publication.

## Verification

### Automated tests

| Suite | Executed | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| Library | 178 | 178 | 0 | 0 |
| Binary/UI state | 4 | 4 | 0 | 0 |
| **Total** | **182** | **182** | **0** | **0** |

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --all-targets -- -D warnings`: pass, no warnings.
- `cargo build --release`: pass.
- `cargo doc --no-deps` with `-D warnings`: pass (0.1.0 baseline; documentation set updated).

### Real GPUI startup

The native window was launched from the real Wayland session and ran for 10 seconds without
errors or panics (first telemetry sample at 538 ms in the debug build). No desktop automation,
global input or screen capture was used.

### Automated UI verification scope

UI interaction logic is covered by pure state tests (navigation, filtering, favorites, hiding,
sorting, legacy identity migration, pagination state). GPUI render-level interaction tests were
not established: no `TestAppContext` harness is configured in this project. That is the exact
blocker; it is not reported as verified.

### Real-hardware verification

On the development laptop (Ubuntu 26.04, Wayland, AMD Ryzen 9 9955HX, 30 GiB, AMD iGPU +
suspended NVIDIA dGPU, two NVMe drives, battery):

- CPU topology, per-core utilization and reported frequency update from `/proc/stat` and cpufreq.
- Memory total/available/used matched `free -b` within sampling tolerance (available 18.31 GB vs
  18.29 GB, used 13.91 GB vs 13.94 GB).
- Sensors matched `sensors` closely: Tctl 50.125 vs 50.1 °C, Tccd1 41.375 vs 41.4 °C, AMD edge
  49 vs 49 °C, NVMe 37.85 vs 37.9 °C, CPU fan 2800 vs 2820 RPM.
- PCI: 45 devices, matching `lspci` (45 entries).
- USB: 11 devices, matching `lsusb` and the sysfs device count.
- Storage activity and battery state were read successfully.
- The suspended NVIDIA GPU was not queried; the AMD iGPU provided telemetry.

### SMART permission limitation

A real query on `/dev/nvme0n1` as the normal user returns valid smartctl JSON without SMART
data and exit-status bit 1 with "Permission denied". HardwareScope reports
`permission_restricted` (CLI exit code 2) and never requests elevation. SMART values were
therefore verified with synthetic JSON fixtures only, not with real privileged readings.

## Performance

Method: release binary, one GUI instance, 8-second window after 3 seconds of warm-up, reading
`/proc/<pid>/stat`, `/proc/<pid>/status` and `/proc/<pid>/io`.

| Measurement | 0.1.0 | 0.2.0 |
| --- | --- | --- |
| First telemetry sample | 425 ms | 421 ms |
| Initial sampling work | 110 ms | 92.7 ms |
| CPU, ordinary monitoring | 0.75 % of one core | 1.12 % of one core |
| Resident memory | 204.1 MiB | 198.8 MiB |
| Threads | 56 | 53 |
| Open descriptors | 77 | 78 |
| Disk writes during the window | 0 B | 0 B (36,864 B once at startup) |

The differences between runs are within noise for a single short window; **no performance
improvement is claimed**. The HS-10 change removes logically unnecessary redraw requests, but
this measurement cannot demonstrate a reliable effect. Memory, thread and descriptor counts
include GPUI, the Vulkan driver and font caches, not only HardwareScope-owned workers.

## Remaining limitations

- SMART data on real drives requires root; only the permission-restricted path is verified.
- NVIDIA live telemetry is intentionally skipped while the dGPU is suspended; Intel GPUs were
  not available for real verification.
- CPU idle states, throttling counters and vulnerability mitigations are not implemented.
- GPUI render-level tests, native file picker, customizable dashboard, chart hover inspection,
  collapsible sensor groups, desktop notifications and a full localization audit remain.
- USB hotplug requires an explicit inventory refresh.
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
| CI-equivalent checks | `cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked` |

Executable path: `target/release/hardwarescope` (or `target/debug/hardwarescope`).
