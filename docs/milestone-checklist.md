# Milestone checklist

Recovery point for the 0.2.0 development effort. Resume from this file and the working tree
instead of rereading the repository.

## Project state

- Application: HardwareScope **0.2.0**
- Branch: `main`
- Repository: `Alexandru2984/trying_SubQ-Savant-1.4-`
- Toolchain: Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0)
- GUI: GPUI 0.3.0 + gpui_platform 0.3.0
- Starting commit for 0.2.0: `6a216ce`
- Last fully CI-verified code commit from 0.1.0: `471422b` (run `49429764592`)

## Phase A - correctness and reliability: complete

- [x] **HS-01 recording ownership**: `Storage::open` no longer mutates recording lifecycle;
  `recover_interrupted_sessions` is explicit. A `flock` profile lock gives one owner;
  secondary instances open the database read-only. Tests cover multiple connections, read-only
  writes, ownership contention and isolated profiles.
- [x] **HS-02 recording failures**: `RecordingWriter::flush` retains buffered samples on error.
  Recording runs on a dedicated writer thread with a bounded queue, short SQLite busy timeout,
  bounded retries and an explicit failed state shown in the UI. Tests cover injected write
  failure, lock contention, queue overflow and shutdown.
- [x] **HS-03 export publication**: `export::publish_with` writes to a unique staging file and
  publishes with a no-clobber hard link. Reports and session exports use it. Tests cover
  repeated exports, concurrent publication, failure cleanup, Unicode names and cancellation.
- [x] **HS-04 sampling semantics**: the live channel is a newest-snapshot slot (older
  unconsumed snapshots are replaced and counted). Recording is fed from the sampling worker
  through its own bounded queue, independent of UI consumption. Tested without UI draining.
- [x] **HS-05 collector cadence**: GPU and process results are preserved between scheduled
  ticks, with per-collector timestamps and freshness flags. Stale GPU state is not flattened
  as new observations. Tests cover different cadences.
- [x] **HS-06 shutdown**: benchmark, export, SMART, recording and sampling workers are owned
  and joined. Disconnected benchmark channels are surfaced instead of leaving a permanent
  "running" state. Benchmark cancellation and sampling shutdown are tested.
- [x] **HS-07 memory benchmark safety**: aggregate allocation (both latency vectors, both copy
  buffers) is checked against limits and `MemAvailable`; allocation is fallible; unknown
  availability refuses to run. Tested with tiny limits and impossible allocations.
- [x] **HS-08 historical export**: samples stream from SQLite in bounded batches; CSV and JSON
  are written progressively; cancellation removes the staging file; progress counts written
  rows. Tested with 1200-row sessions.
- [x] **HS-09 settings persistence**: unique `create_new` temporary file, `fsync`, atomic
  rename, no symlink following. Tested with concurrent saves, failure preservation and a
  symlinked destination.
- [x] **HS-10 UI updates**: the ticker notifies only when state changed; benchmark progress
  still redraws while running. Measured (see report): the effect is below run-to-run noise, so
  no improvement is claimed beyond the logical reduction.

## Phase B - hardware coverage

- [x] SMART/NVMe health through manual, read-only `smartctl`/`nvme` queries; JSON fixtures for
  healthy, degraded, ATA, malformed, permission-restricted and nvme-cli responses.
- [x] PCI inventory (class, driver, NUMA, IOMMU group, PCIe link).
- [x] USB inventory (topology, class, speed, power, driver, hub relation).
- [x] Stable sensor identity from device topology with legacy favorite compatibility.
- [x] SHA-256 workload added; the previous "hash" workload is now accurately named FNV-1a.
- [ ] CPU idle states, throttling counters and vulnerability mitigations: not implemented.
- [ ] Full GPU vendor matrix: NVIDIA telemetry intentionally skipped while suspended; Intel
  not available on this machine.

## Phase C/D - partial, explicitly documented

- [x] Sensor search, sort, favorites, hiding, min/max/avg, per-sensor identity, reset stats.
- [x] Recording pause/resume, pagination, streaming CSV/JSON export, explicit deletion.
- [x] Alert rules with threshold/hysteresis/duration/cooldown, enable, delete, bounded history.
- [ ] Collapsible sensor groups, expand/collapse all, pinned sensors, copy values, per-sensor
  chart view.
- [ ] Customizable overview layout and chart hover inspection.
- [ ] Native file/directory picker (storage benchmarks still require confirming the temporary
  directory).
- [ ] SVG navigation icons, richer text input (selection, clipboard), full localization audit.
- [ ] GPUI render-level interaction tests.
- [ ] Desktop notifications for alerts.

## Verification

- Automated tests: 178 library + 4 binary = **182**, zero failed, zero ignored.
- `cargo fmt --check`, `cargo clippy -D warnings`, release build: pass.
- Native window launch: verified for 10 s without errors.
- Real hardware: CPU/memory/sensors/battery/disk cross-checked; PCI 45 and USB 11 match
  `lspci`/`lsusb`; SMART query reports `permission_restricted` without data, as expected
  without root.
- CI: final run recorded in `docs/implementation-report.md` after push.

## Deferred / blocked, with reasons

| Item | Reason |
| --- | --- |
| Elevated SMART data | Requires root; the application never requests elevation. |
| NVIDIA live telemetry | Discrete GPU runtime-suspended; conservative policy intentionally skips it. |
| Native file picker | GPUI has no built-in dialog; a validated path entry is the documented fallback. |
| GPUI render tests | No TestAppContext harness is configured; pure UI-state tests are used instead. |
| Custom dashboard / chart hover | Remaining Phase C scope, not completed in this milestone. |

## Key decisions

- One profile owner via `flock`; secondary instances are read-only for recordings.
- Recording decoupled from the UI through a bounded queue and writer thread.
- Newest-snapshot slot instead of a lossy multi-entry channel.
- Sensor IDs use a device-topology hash; legacy favorite keys are migrated on toggle.
- SMART is manual and per device; no polling and no elevation.
- No project license was chosen.

## Recovery instructions

1. Read this file and `AGENTS.md`.
2. Check `git status`; keep uncommitted work.
3. Continue with the unchecked Phase C/D items or verify the final CI run.
