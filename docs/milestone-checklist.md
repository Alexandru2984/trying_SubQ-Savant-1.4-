# Milestone checklist

Status of the 0.1.0 development effort. This file is the recovery point if a session is
compacted: resume from here and from the working tree instead of rereading the repository.

## Project state

- Application: HardwareScope 0.1.0
- Branch: `main`
- Repository: `Alexandru2984/trying_SubQ-Savant-1.4-`
- Toolchain: Rust 1.100.0 (pinned, matches upstream GPUI 0.3.0)
- GUI: GPUI 0.3.0 + gpui_platform 0.3.0

## Milestone A - Native foundation: complete

- [x] Repository verified (existing `main`, remote, legitimate history preserved)
- [x] `AGENTS.md` with permanent project rules
- [x] Cargo package (library + binary), edition 2024, committed lockfile
- [x] Official GPUI toolchain established; no `RUSTC_BOOTSTRAP`, no local GPUI fork
- [x] Native GPUI window launches
- [x] Theme system (dark/light/system with documented resolution limits)
- [x] Navigation shell with collapsible sidebar
- [x] Settings model with validation and atomic persistence
- [x] Initial documentation
- [x] Automated tests

## Milestone B - Real monitoring: complete

- [x] Hardware discovery (`/proc`, `/sys`, DMI, DRM, power supply)
- [x] CPU inventory and utilization
- [x] Memory monitoring
- [x] Storage inventory and activity
- [x] Network monitoring
- [x] Sensor discovery and normalization
- [x] Battery information
- [x] Operating-system inventory
- [x] Central sampling engine with bounded queue and pause/resume
- [x] Live dashboard and bounded historical chart buffers
- [x] Deterministic collector tests
- [x] Real-hardware values verified against independent `/proc`/`free` readings

## Milestone C - Professional coverage: complete for 0.1.0

- [x] Detailed CPU page
- [x] Graphics inventory
- [x] NVIDIA NVML monitoring with conservative wake policy
- [x] AMD/Intel hwmon/DRM collectors
- [x] Detailed storage inventory
- [x] Unified sensor workspace (search, filter, sort, favorites, hide, statistics)
- [x] Motherboard/DMI inventory
- [x] Process monitoring
- [x] Power and battery page
- [ ] SMART/NVMe health attributes - deferred (see below)

## Milestone D - Productivity and history: complete

- [x] Favorite and hidden sensors
- [x] Search and filtering
- [x] Historical charts
- [x] Optional SQLite recording
- [x] Local report generation (text/JSON/CSV/HTML)
- [x] Privacy controls and redaction
- [x] Settings workspace
- [x] English and Romanian localization
- [x] Local threshold alerts with hysteresis and cooldown

## Milestone E - Controlled benchmarks: complete

- [x] CPU integer/float/hash workloads
- [x] Memory copy/latency workloads
- [x] Safe file-based storage workload
- [x] Cancellation and progress
- [x] Result persistence
- [x] Methodology documentation

## Milestone F - Engineering verification: complete

- [x] `cargo fmt --check`
- [x] `cargo clippy --all-targets -- -D warnings`
- [x] `cargo test` (132 tests)
- [x] Release build
- [x] Application startup smoke verification
- [x] Narrow real-hardware verification
- [x] Performance measurements
- [x] Documentation set
- [x] GitHub Actions workflow
- [x] Commit and push
- [x] CI result verified for the pushed commit (run `49429764592`, passed)

## Deferred / blocked, with reasons

| Item | Reason |
| --- | --- |
| SMART/NVMe health | Requires a privileged external tool on most systems; no elevation helpers are allowed. Must be implemented as an explicit, timeout-bounded read-only query. |
| PCI/USB device inventory beyond GPUs | Scope prioritization; DMI and DRM cover the verified machine. |
| GPU benchmark | No defensible methodology without additional compute infrastructure; explicitly secondary. |
| Automated GPUI render/pixel tests | No headless render harness established; startup smoke + pure UI-state tests are used instead. |
| Accessibility conformance | Requires a real audit; basic focus/keyboard search implemented. |
| Directory picker | GPUI has no built-in file dialog; uses a confirmed temporary directory. |
| Windows/macOS/FreeBSD collectors | Not implemented; no platform support claimed. |

## Key decisions

- One Cargo package (library + binary) instead of a workspace of micro-crates.
- One GPUI window with pages and a collapsible sidebar.
- One sampling worker thread; bounded snapshot channel with drop counting.
- Direct `/proc`/`/sys` parsing instead of a large system-information framework; `sysinfo` only
  for mounted-filesystem capacities.
- JSON settings; SQLite only for recordings and benchmark results.
- Sensor identity from chip/category/label plus occurrence suffix, never hwmon numbers.
- Typographic navigation markers instead of mixed icon sets.
- Project license intentionally not chosen; documented as pending.

## Recovery instructions

1. Read this file plus `AGENTS.md`.
2. Inspect `git status` and the working tree; do not discard uncommitted changes.
3. Continue the unchecked item in Milestone F.
4. Run focused tests while changing code; run the full suite before declaring completion.
