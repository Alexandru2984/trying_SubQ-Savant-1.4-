# AGENTS.md

Permanent engineering rules for **HardwareScope**, a native Linux hardware
monitoring, diagnostics and benchmarking application written in Rust with GPUI.

All repository documentation, source comments, identifiers and commit messages
are written in **English**. The user-facing interface is localized into English
and Romanian.

## 1. Project scope and architecture

- Single Cargo package: a `hardwarescope` library (`src/lib.rs`) plus the
  `hardwarescope` binary (`src/main.rs`).
- Keep hardware collectors independent from graphical rendering.
- Layering: `platform` (raw Linux interfaces) -> `model` (metrics, snapshots)
  -> `sampling` (background engine) -> `history`/`storage`/`report`/`benchmark`
  -> `ui` (GPUI) and `cli`.
- The UI never reads `/proc` or `/sys` directly; it consumes structured
  snapshots produced by collectors.
- Separate static inventory, dynamic telemetry, historical samples, derived
  measurements, user settings and presentation.
- Platform-specific code lives under `src/platform/<os>/`; generic models and
  UI code stay platform-neutral.
- Do not create micro-crates, services, daemons or unnecessary abstraction
  layers.

**Engineering principle:** Prefer the simplest reliable implementation that
satisfies the actual requirements. Do not introduce unnecessary abstractions,
frameworks, services, dependencies, configuration systems or architectural
complexity merely because they might become useful in the future.

## 2. Rust coding standards

- Rust edition 2024, stable toolchain, `cargo fmt` and `cargo clippy -D warnings`.
- Prefer safe Rust. Any `unsafe` block must be narrowly scoped, justified in a
  comment and covered by tests where feasible.
- No uncontrolled `unwrap()`/`expect()` in runtime data paths. They are allowed
  for documented internal invariants and in tests.
- Use typed errors (`thiserror`) at library boundaries; `anyhow` only in the
  binary/CLI entry points.
- Parse untrusted kernel text defensively: handle malformed lines, missing
  fields, overflow, `NaN`/infinite values and non-UTF-8 data.
- Keep numeric precision internally; format for humans only at the
  presentation layer.
- Avoid cloning large snapshots; pass references or `Arc` where justified.

## 3. GPUI development

- GPUI is mandatory; never replace it with a webview, Electron, Tauri, GTK,
  Qt, Iced, egui or Slint.
- Verify APIs against the actual published `gpui` crate source/documentation;
  never guess an interface.
- Use one GPUI window with a consistent workspace and a collapsible sidebar;
  sections are pages, not unrelated windows.
- Use GPUI's GPU-accelerated primitives; keep per-frame work bounded and avoid
  continuous animation when nothing changes.
- Do not block the UI thread with filesystem or hardware work. Sampling runs
  on a worker thread and communicates through bounded channels.
- UI tests use GPUI's test facilities or pure state/rendering-data tests; they
  never depend on the user's personal desktop.

## 4. Hardware safety

- Hardware access is **strictly read-only**: `/proc`, `/sys`, documented
  read-only DRM/hwmon/powercap/power-supply interfaces, NVML read-only queries.
- Never implement or execute: overclocking, undervolting, fan control, power or
  thermal limit changes, governor changes, BIOS/UEFI writes, firmware flashing,
  EC writes, arbitrary MSR access, PCI writes, `/dev/mem`, kernel modules,
  raw disk writes, partition changes, destructive SMART/NVMe operations,
  network changes or process termination.
- Never run the application as root. Never require `sudo`, setuid helpers,
  capabilities, daemons or udev rule changes for ordinary functionality.
- A metric that needs privileges is reported as unavailable/permission
  restricted; permissions are never weakened to obtain readings.
- SMART/NVMe health queries are optional, read-only, slow-polled and never run
  short/extended self-tests or administrative writes.
- Do not wake a suspended discrete GPU unnecessarily. NVIDIA telemetry is
  conservative by default and opt-in.
- No hardware identifiers are required beyond what a feature actually shows.

## 5. Privacy

- Never read or export credentials, SSH keys, API keys, browser profiles,
  password managers, shell history, environment dumps or personal documents.
- Process monitoring does not read `/proc/PID/environ`, process memory or full
  command lines.
- Reports and exports redact by default: serial numbers, GPU UUIDs, machine
  IDs, hostnames, usernames, MAC/IP addresses, Wi-Fi names, personal paths and
  command lines.
- Device-derived strings are untrusted input: escape them for HTML and guard
  CSV against formula injection.
- No telemetry, analytics, cloud services, accounts, crash uploads or network
  monitoring of user traffic.

## 6. Filesystem restrictions

- Work only inside the current project directory, project build artifacts and
  task-owned temporary directories (prefer `/tmp/opencode`).
- Do not search the home directory, read unrelated repositories or touch
  personal files, application configuration or other agents' files.
- Do not run `git clean -fdx`, broad recursive deletion or destructive
  cleanup. Only exact artifacts created by this task may be removed.
- Do not modify OpenCode configuration or other development environments.

## 7. Desktop automation restrictions

- Never simulate global keyboard/mouse input, control unrelated windows,
  capture the whole desktop, open system settings or change network/Bluetooth/
  power settings.
- Graphical verification is limited to launching HardwareScope itself,
  preferably in an isolated session where available.
- Track every started instance, close it gracefully, never leave several
  running. At most one intentional preview may remain open.
- If application-only visual verification is unsafe, document the limitation.

## 8. Dependencies and supply chain

- Evaluate the real need before adding a crate; do not add a dependency to
  replace ten lines of straightforward safe Rust.
- Prefer published stable crates with reproducible versions; `Cargo.lock` is
  committed for this application.
- Never combine incompatible GPUI revisions or unverified forks.
- Pin a Git dependency to an exact commit if one is genuinely necessary, and
  document why.
- Review licenses of crates, native libraries, fonts and icons; preserve
  required third-party notices.
- Do not install global toolchains or update every dependency indiscriminately.

## 9. Resource management

- Bounded queues, bounded ring buffers and bounded caches. No unbounded growth.
- Central sampling engine with monotonic timing for all derived rates.
- Distinct sampling intervals per category (CPU/memory/network/disk ~1 s,
  processes ~2 s, GPU/sensors ~1-2 s, SMART much slower, static inventory at
  startup or explicit refresh).
- No busy waiting, no per-sensor threads, no repeated expensive discovery, no
  continuous external process spawning.
- Disk recording is opt-in; when it is disabled there are no continuous
  database writes.
- The application must stay lightweight: low CPU, bounded memory, minimal disk
  writes and no unnecessary GPU wakeups.

## 10. Metric correctness

- Never fabricate values. A missing sensor is an explicit availability state
  (`Unsupported`, `PermissionRestricted`, `TemporarilyUnavailable`, `Stale`,
  `DeviceDisconnected`, `InvalidReading`, `NotSampled`, `Disabled`), never a
  numerical zero.
- Distinguish measured, derived, estimated, vendor-reported, cumulative and
  static values. Keep units and sources explicit.
- Use delta-based calculations with monotonic elapsed time; handle initial
  samples, counter resets, wraparound where documented, hotplug and
  suspend/resume discontinuities.
- CPU accounting follows Linux semantics (guest time is already included in
  user/nice and must not be double-counted).
- Diskstats sectors are fixed 512-byte accounting units; never substitute the
  physical sector size.
- Memory "available" is `MemAvailable`, not `MemFree`.
- Do not sum overlapping domains (energy domains, virtual/physical network
  interfaces, partition and whole-disk counters) and call the result total.

## 11. Testing

- Every functional feature has meaningful automated regression coverage
  wherever technically feasible.
- Prefer deterministic fixture-based parser/calculator tests over hardware
  dependencies. Tests must not require root, a GPU vendor, a physical NVMe or
  any particular machine.
- Mocked or fixture hardware is never reported as independently verified
  physical hardware.
- UI/integration tests verify actual state changes, not merely the existence
  of controls.
- Security/privacy tests cover malformed telemetry, untrusted device names,
  extreme numbers, invalid units/configuration, unsafe output paths, report
  escaping, CSV injection and redaction.
- Benchmarks in tests use tiny bounded workloads, never full-load stress.
- **Never weaken existing assertions merely to obtain a successful test.**
- Manual verification is reserved for subjective visual quality, genuinely
  hardware-specific behavior and explicitly documented limitations.

## 12. CI

- GitHub Actions on Linux: formatting, `cargo check --locked`, clippy with
  `-D warnings`, tests, release build.
- Provision GPUI native dependencies reproducibly.
- No `continue-on-error` hiding important failures, no skipped mandatory
  tests, no root hardware access, no physical GPU requirement.
- A passing badge must represent actually executed verification. If graphical
  startup cannot be verified on a runner, the exact limitation is reported.

## 13. Documentation

- Keep `README.md` and `docs/` accurate about what is actually implemented,
  measured or still limited.
- Document metric semantics: source interface, platform, measured vs derived,
  unit normalization, sampling needs, permission needs, limitations.
- Keep `docs/milestone-checklist.md` current so work can resume after context
  compaction.
- Never invent benchmark numbers or verification results.

## 14. Localization

- English and Romanian, with correct diacritics (ă, â, î, ș, ț).
- No English-only strings scattered through components; go through the
  localization layer.
- Do not translate manufacturer names, driver identifiers or established
  technical abbreviations incorrectly.
- Repository documentation and code stay in English.

## 15. Git operations

- Repository: `Alexandru2984/trying_SubQ-Savant-1.4-`, branch `main`.
- Preserve legitimate existing history and identity. Never force-push, never
  rewrite history, never change repository visibility or global Git config.
- Review staged changes before committing; stage only relevant files.
- Short, direct English commit messages ("Add native GPUI workspace").
- Never commit build output, local databases, recordings, private reports or
  credentials. `Cargo.lock` is committed.

## 16. Attribution restrictions

- Zero LLM/coding-agent attribution in the repository or Git history: no
  co-authored/generated-by trailers, AI badges, agent signatures, contributor
  entries or branding in source, docs, commits or metadata.
- Preserve legally required third-party copyright and license notices.

## 17. Accurate reporting and scope control

- Do not claim completion for placeholders. Unfinished sections are omitted or
  clearly marked.
- Do not claim platform support that is not implemented and verified.
- Do not inflate the version number; `0.1.0` is the first verified release.
- Deferred scope is documented, not half-implemented behind fake abstractions.

## 18. Recovery after context compaction

- Resume from `docs/milestone-checklist.md` and the actual working tree.
- Do not reread the entire repository or re-inspect already understood
  dependencies.
- Do not discard uncommitted changes. Verify with focused tests while working
  and with the full suite before declaring a milestone finished.
