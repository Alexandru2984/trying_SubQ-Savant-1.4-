# Implementation report

## Project state

| Item | Value |
| --- | --- |
| Application | HardwareScope **0.5.0** |
| Repository | `Alexandru2984/trying_SubQ-Savant-1.4-` |
| Branch | `main` |
| Toolchain | Rust 1.100.0 (pinned; matches upstream GPUI 0.3.0) |
| GUI | GPUI 0.3.0 + gpui_platform 0.3.0 (Wayland/X11) |
| Latest CI-verified code commit | `4e846fb` (run `49799492766`) |

| Local suite at `4e846fb` | 367 tests: 297 library + 68 binary + 2 integration, zero failures |

0.5.0 is a Linux milestone. The version is intentionally unchanged while the remaining
platform-limited verification is documented.

## Scope delivered

### Native GPUI foundation and monitoring

Single native window with a collapsible sidebar and 16 sections; dark/light/system themes;
English/Romanian localization. Real Linux collectors for CPU, memory, storage, network, hwmon
sensors, DRM/GPU, batteries, RAPL, processes, DMI/OS, PCI and USB. One background sampling
worker with independent collector cadences, a newest-snapshot slot and explicit freshness.

### Diagnostics and hardware information

CPU topology (packages, cores, sibling threads, NUMA, offline CPUs), idle-state residency,
thermal-throttle counters, kernel vulnerability status and reported thermal trip points;
expanded memory diagnostics (anonymous, slab, huge pages, fault rates, zram/zswap, per-NUMA);
hierarchical PCI and USB explorers; per-process opt-in history keyed by PID and start time.

### Historical analysis and persistence

Versioned SQLite schema with bounded, indexed metric/time queries, exact summaries,
peak-preserving bucket downsampling, A/B comparison statistics, interactive historical charts,
raw CSV/JSON/HTML comparison exports, recording metadata (name/description) editing and
export-before-delete. Exactly one process owns a profile; secondary instances are read-only for
persistent state.

### Snapshots, diagnostics, backup

Versioned hardware snapshots with bounded validated import, comparison, persistence, workspace
management and sanitized TXT/JSON/HTML reports. An evidence-based diagnostic rule engine with a
native Diagnostics workspace. Profile backup/restore uses SQLite's online backup API, a
versioned SHA-256 manifest, bounded validation, private staging and atomic publication; it
refuses the active profile.

### Benchmark laboratory

CPU integer/float/FNV-1a/SHA-256, Zstandard compression with round-trip verification, memory
copy/read/write, pointer-chasing latency sweep, sequential and separated random storage
read/write with latency percentiles, Direct I/O mode, optional GPU compute and transfer
workloads with CPU-reference validation. Persisted suites, CPU scaling analysis with bar
charts, compatibility-aware result comparison, benchmark comparison export and opt-in
telemetry correlation with markers.

### Desktop integration

Opt-in StatusNotifierItem tray (ksni) with Open/Pause/Resume/Minimize/Exit; runtime SNI
registration and D-Bus menu dispatch verified. Compact second window sharing the same
application entity and sampler. Native directory chooser, notifications and clipboard through
GPUI.

## Defects found and corrected

| Area | Defect | Correction |
| --- | --- | --- |
| Powercap discovery | Cyclic sysfs links caused unbounded recursion | Canonical-path visited set and depth limit |
| Sampling test | Fixed sleeps and real hardware made CI flaky | Explicit start/stop acknowledgments and condition deadlines |
| Storage | Opening any connection marked active recordings interrupted | Recovery is explicit and owner-only; `flock` profile ownership |
| Recording | Failed flush discarded buffered samples | Buffer retained until the transaction succeeds; writer thread with bounded queue |
| Recording | Terminal states could be overwritten by stale pause | State guard |
| Deletion | Active sessions could be deleted | `ProtectedActive` outcome at the storage boundary |
| Historical queries | Unchecked `u64`→SQLite `i64`, loose point budget, lost gaps, duplicate accounting | Checked conversions, strict budget, gap markers, explicit upsert semantics |
| Export | Export used the global profile path instead of the app's configured database | Uses `self.database_path` |
| Export | Existing files could be overwritten | Staging + no-clobber hard-link publication |
| SMART | Valid JSON without health data was marked available | Availability derived from actual health fields and smartctl messages |
| Memory parsing | Plain counts were scaled as KiB | Unit-aware meminfo parsing |
| History worker | A dead worker left the UI loading forever | Disconnection is reported and state cleared |
| Benchmark worker | A dead worker left a permanent "running" state | Disconnection is reported |
| Benchmark cleanup | Cleanup could remove a substituted pathname | Inode identity checked before deletion |
| GPU waits | Unbounded poll/channel waits; unchecked output | 10 s deadlines, bounded receives, non-finite rejection, kernel vs total timing |

## GPU verification

| Aspect | Result |
| --- | --- |
| Correctness | Vector addition compared with a CPU reference |
| Software adapter | llvmpipe (Vulkan), mandatory in CI when installed |
| Physical adapter | AMD iGPU (RADV RAPHAEL_MENDOCINO), `max_error=0` |
| Transfer rates (AMD iGPU) | H2D 13.9 GiB/s, D2H 16.4 GiB/s, device copy 6.7 GiB/s |
| NVIDIA dGPU | Never selected or initialized; runtime power management untouched |
| Timing semantics | Separate setup, shader/pipeline, warm-up, dispatch, copy and readback times (llvmpipe example: setup 941 ms, shader 1.8 ms, warm-up 2.1 ms, kernel 0.4 ms, readback 0.3 ms). Vector-add throughput is dispatch-only; transfer phases are timed after an explicit queue submission |
| Result metadata | Adapter name, adapter class and workload parameters are typed fields |

Physical-GPU tests are `#[ignore]`d and distinguished from the mandatory software test. No
gaming FPS or universal score is claimed. The transfer figures come from an integrated GPU
with unified memory and are not PCIe bandwidth claims.

## Verification

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --all-targets -- -D warnings`: pass (default and `gpu-compute`).
- `cargo test`: 357 tests, zero failures.
- Optional GPU tests: 3 passed, 2 ignored by design (physical adapter required).
- `cargo doc --no-deps` with `-D warnings`: pass.
- Release build and native startup: pass.
- CI: green on the verified commits listed above; each push is checked on GitHub Actions.

GPUI interaction tests use the official `TestAppContext` harness and assert resulting state:
navigation, theme/language, search filtering, favorites, sensor groups, dashboard layout,
multi-GPU selection, CPU topology, metric inspector, clipboard, notifications, benchmarks,
directory chooser, workspace profiles, snapshot import/rename, process pinning, compact-window
sharing and close, command palette, IME replacement (including surrogate pairs), tray actions,
and accessibility role/label registration.

## Performance

Three-minute release measurements (one window, 1 s sampling, `/proc/<pid>` counters):

| Run | CPU avg / peak | RSS peak / steady | Growth | Threads / fds |
| --- | --- | --- | --- | --- |
| Earlier 0.5 series | 1.49–1.60 % / 3 % | ~200 MiB | +0.9 MiB / 177 s | 52–53 / 78 |
| Latest measured | 0.91 % / 3 % | 201.0 / 194.8 MiB | −6.0 MiB / 177 s | 53 / 78 |

First telemetry was 421–441 ms; initial sampling was 49–113 ms. Run-to-run variance means no
optimization is claimed. Ordinary monitoring produced no continuous disk writes. GPU compute
and transfer correctness runs are not performance benchmarks.

### Thirty-minute soak

Isolated profile, release build, ordinary monitoring (no recording, no navigation), 360
five-second samples over 30.0 minutes:

| Measurement | Result |
| --- | --- |
| CPU average / peak (5 s) | 1.27 % / 15.00 % of one core |
| RSS first / steady / peak | 195.3 / 194.4 / 196.7 MiB |
| RSS trend | −0.12 MiB/min (no upward growth) |
| Threads first → last | 53 → 53 |
| Descriptors first → last | 78 → 78 |
| `write_bytes` growth | 0 bytes |
| Database size growth | 0 bytes |
| First telemetry / sampling | 427 ms / 48 ms |

### Thirty-minute interaction soak

The same isolated-profile harness ran with the application-owned interaction mode
(`HARDWARESCOPE_SOAK_SECONDS=1800`): page navigation every five seconds, the compact window open
over the same entity, and a safe recording active. No desktop automation was used; the
application drove its own state.

| Measurement | Result |
| --- | --- |
| Duration / samples | 29.8 min / 358 (two runs) |
| CPU average / peak (5 s) | 1.91–1.93 % / 14.8–15.0 % of one core |
| RSS first / steady / peak | 204.8 / 211.3 / 212.0 MiB |
| RSS trend | +0.27 MiB/min (observed; bounded by design, not proof of leak-free operation) |
| Threads first → last | 54 → 54 |
| Descriptors first → last | 93 → 92 |
| `write_bytes` growth | 0 bytes (data still in page cache) |
| Database size growth | 26,218,496 bytes (recorded telemetry) |
| Responsiveness: max navigation update | 0.028 ms |
| Responsiveness: max timer overshoot (5 s tick) | 1.07 ms |
| Shutdown | Application stopped itself after the soak; exit status 0 |

A finite soak cannot prove the absence of memory leaks; it shows the observed resource
behaviour. The database growth is expected while recording and is bounded by the recording
queue, batching and retention settings.

Shutdown coverage: active recording finalization, benchmark cancellation and background-export
cancellation/join are each exercised by bounded GPUI tests.

## Security and privacy

No telemetry, accounts or network access. No credentials, environment dumps, command lines,
process memory, MAC/IP addresses or serial numbers are collected. Reports redact personal
paths and identifier-shaped values by default; HTML is escaped and CSV is protected against
formula injection. Hardware access is read-only and never runs as root. Imported snapshots and
manifests are treated as untrusted and bounded.

## Remaining limitations

- Screen-reader output cannot be asserted: the GPUI test harness exposes no accesskit tree API,
  and driving a screen reader on the personal desktop is prohibited. Roles and labels are
  attached and asserted through an in-project registry; no conformance is claimed.
- Real input-method-engine behavior is not exercised; `EntityInputHandler` is tested with
  simulated composition, commit and cancel.
- `MinimizeToTray` cannot execute `Window::minimize_window` in `TestPlatform`; the decision and
  state are tested through a command seam.
- NVIDIA live telemetry remains unverified because the dGPU is runtime-suspended and is never
  woken for development verification.
- Real SMART values require root; only the permission-restricted path is verified.
- Project licensing is undecided; no license has been selected and no installer is published.

## 0.6.0

Version 0.6.0 keeps the architecture and user data of 0.5.0 and adds advanced Linux
observability: cgroup v2 per process, process tree and I/O rates, event-driven device discovery,
storage-controller and SMBIOS memory-device inventory, frequency residency, power/thermal
history, analytics range statistics with a bounded searchable timeline, sensor source/freshness
inspection, benchmark variability and alert bindings to concrete sensors.

Verification on the 0.6.0 tree: 410 tests (334 library + 74 binary + 2 integration), Clippy clean
with and without `gpu-compute`, documentation clean under `-D warnings`, Release build, and
native startup with first telemetry at 430 ms.

Three-minute isolated-profile soak versus the 0.5 baseline: CPU 1.07 % average (baseline
0.91 %) with the same 3 % peak, RSS 197.8 → 198.7 MiB, threads 53 → 54, descriptors 78 → 79,
zero disk writes and zero database growth in both. The small thread/descriptor increase is
consistent with the inotify monitor; no optimization or regression is claimed from one run.

Remaining partial workstreams and accepted blockers: deeper multiple-recording timeline
analysis, full benchmark warm-up methodology, further native UX polish, and the documented
platform limits for screen-reader output, real input-method engines and the `MinimizeToTray`
window call in `TestPlatform`.

## 0.6.0 stabilization checkpoint

- Latest verified code commit `85f45e7`; CI run `50334961228` passed.
- Local suite: 421 tests (342 library + 77 binary + 2 integration), zero failures; GPU tests
  6 passed with 2 intentionally ignored (physical adapter required).
- Added after the 0.6.0 release tag: four-recording historical comparison, cross-domain
  correlation observations in the timeline, compact-window metric selection, alert sensor
  bindings, storage-controller and SMBIOS memory-device inventory, sensor source/freshness
  inspection, progressive configurable benchmark repetitions, and in-project accessibility
  assertions.
- `fmt`, Clippy (default and `gpu-compute`), documentation with `-D warnings`, Release build
  and native startup pass on this code.
- Remaining platform blockers are unchanged: screen-reader output, a real input-method engine
  and `Window::minimize_window` in `TestPlatform`.
