# Milestone checklist

Current milestone: **HardwareScope 0.7.0** on `main`.
Baseline: verified 0.6.0 at `30bc07c`.

Historical 0.6.0 checkpoint notes were superseded by this matrix. They remain in
Git history; the current recovery checkpoint is
[`development-progress.md`](development-progress.md).

## Project state

| Item | Value |
| --- | --- |
| Version | `0.7.0` (`Cargo.toml`, `Cargo.lock`) |
| Schema | SQLite `user_version = 7` |
| Toolchain | Rust 1.100.0, edition 2024 |
| GUI | GPUI 0.3.0 + gpui_platform 0.3.0 |
| Platform | Linux (Wayland/X11) |
| Local suite | 508 tests: 425 library, 78 binary, 5 integration; zero failures |
| Lints | `cargo clippy --all-targets -D warnings` passed |
| Release build | `cargo build --release --locked` passed |
| CI | GitHub Actions run `50376501472` passed on `98c30e0` (Linux build and tests, 5m10s); earlier 0.7.0 run `50374439747` passed on `a34d862` |

## 0.7.0 gates

| Gate | Status | Evidence | Limitation |
| --- | --- | --- | --- |
| Robust anomaly detection | Done | `src/anomaly.rs`: rolling mean/variance/std-dev, EMA, median, MAD, robust z, percentile, abrupt change, trend, hysteresis, duration, cooldown, recovery, metric profiles, bounded monitor; 30 anomaly tests | Statistical heuristics, not manufacturer limits |
| Operating baselines | Done | `src/baseline.rs`: power/workload/thermal/lifecycle context, deterministic keys, resume invalidation; sensitivity setting and manual reset | Contexts are coarse screening classes |
| Unified incident timeline | Done | `src/incident.rs`, `src/analytics.rs`, `src/app.rs`: evidence classes, provenance, merge/dedup, filters, bounded store, conversions from anomalies/diagnostics/correlations/alerts | Timeline persistence is incident-centric |
| Historical correlation | Done | `src/investigation.rs`: bounded lag search, Pearson over levels/differences, explicit limitations | Correlation is not causation; no p-values |
| Evidence-based diagnosis | Done | `src/investigation.rs`: thermal, memory, storage, battery, sensor-disappearance rules; supporting/contradicting/missing/alternatives/verification | Rule set is intentionally limited |
| Historical storage | Done | `src/storage.rs` schema v7: incidents, events, diagnoses, multi-resolution aggregates; continuous 60 s triggers; min/max/mean/p95/count/missing; background rebuild from History | Exact p95 and non-continuous resolutions require an explicit rebuild |
| Investigation workspace | Done | `src/ui/pages/investigation.rs`: incident list/detail, filter, chart, timeline, evidence, diagnoses, actions, replay, assistant, bundle import/export | Chart cursors are shared per chart, not synchronized across separate charts |
| Evidence bundles | Done | `src/evidence.rs`: versioned bounded JSON+Zstandard, SHA-256 payload integrity, privacy redaction, strict import validation, text/JSON/CSV/HTML renderers; CLI `evidence` | Hash is not a signature |
| Deterministic replay | Done | `src/replay.rs`: bounded frames, seek, speed, pause/resume, event navigation, anomaly re-run, detector comparison, 11 labelled scenarios; CLI `replay` | Cannot reconstruct unrecorded data |
| Local AI | Done with documented limit | `src/assistant.rs`: deterministic evidence-grounded assistant, draft validator, unknown-evidence/unsupported-confirmation rejection | No language-model runtime is bundled; see `docs/local-ai.md` |
| Packaging and release | Done | Version, lockfile, release build, `cargo package` verification, and a local release archive with SHA-256 in the release report | Archive is local; no remote release was published |

## Preserved platform blockers

1. **Screen-reader output** cannot be asserted: GPUI 0.3.0 exposes no
   accessibility-tree assertion API or screen-reader bridge, and driving one on
   the desktop would violate the desktop-automation boundary. No conformance is
   claimed.
2. **Real IME engine behavior** cannot be exercised: the GPUI test harness has
   no IME simulation. `EntityInputHandler` and UTF-16 handling are implemented
   and unit-tested.
3. **`MinimizeToTray` window call** cannot run in `TestPlatform`, which does not
   implement `minimize_window`. Decision logic is tested; the real call is
   documented as a blocker.

## Safety invariants

- Read-only hardware access; no root, setuid, capabilities, kernel modules or
  udev changes.
- No overclocking, undervolting, fan/power/thermal control, firmware writes,
  raw memory or raw block-device access.
- No telemetry upload, accounts, cloud services or network monitoring.
- Suspended NVIDIA GPUs remain untouched by the conservative policy.
- Evidence import cannot execute commands or change configuration.
- Licensing remains undecided; no license file or public installer was added.

## Verification commands

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
cargo doc --no-deps --locked -- -D warnings
```

Manual/limited checks: one isolated-profile three-minute soak (documented in
`docs/performance-0.7.0.md`), no screen-reader or real IME verification, no
remote CI run in this session.

## Recovery instructions

1. Read `AGENTS.md` and `docs/development-progress.md`.
2. Check `git status`; never discard uncommitted work.
3. Run the focused tests for the subsystem, then the full suite.
4. Continue from the "Active development task" and "Acceptance criteria still
   open" sections in the checkpoint.
