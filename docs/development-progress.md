# Development progress checkpoint

## Milestone

- Target: HardwareScope **0.7.0** — offline hardware incident investigation platform.
- Baseline: verified 0.6.0 at `30bc07c`.
- Last committed 0.7.0 foundation: `da0c6b5`.
- Current tree: release-preparation changes on `main` (uncommitted at checkpoint time).

## Current status

The 0.7.0 implementation is complete for the locally testable scope:

- robust, bounded anomaly detection and metric profiles;
- operating-context baselines with sensitivity selection and manual reset;
- unified incident/evidence timeline with persistence and filters;
- historical lagged correlation and evidence-linked diagnoses;
- SQLite schema v6 with multi-resolution aggregates and a background rebuild workflow;
- interactive Investigation workspace with charts, timeline, diagnoses, replay,
  grounded assistant, acknowledge/resolve, and evidence bundle export/import;
- portable, validated evidence bundles with text/JSON/CSV/HTML rendering;
- deterministic replay with 13 labelled scenarios and detector comparison;
- deterministic local assistant plus structured draft validation;
- CLI `replay` and `evidence`;
- version, lockfile, README, CHANGELOG, architecture, storage, anomaly, incident,
  evidence, replay, local-AI, privacy and performance documentation updated.

## Verified results

```text
cargo test --locked
  library:     423 passed, 0 failed
  binary:       78 passed, 0 failed
  integration:   5 passed, 0 failed
  total:       506 passed, 0 failed

cargo clippy --locked --all-targets -- -D warnings   passed
cargo doc (RUSTDOCFLAGS=-D warnings)                 passed
cargo build --release --locked                      passed
cargo package --allow-dirty --locked                 packaged and verified
```

- Isolated 180 s GPUI soak: 1.75 % computed CPU average, 202.7 MiB maximum RSS,
  zero swap, clean exit. See `docs/performance-0.7.0.md`.
- Release archive:
  `/tmp/opencode/hardwarescope-0.7.0-linux-x86_64.tar.gz`
  SHA-256 `ca0913ec33d61251d7a52f3d0c32a48771f7556e07a1bd2bd9000467eefbabef`.

## Key files

- `src/anomaly.rs`, `src/baseline.rs`, `src/incident.rs`
- `src/investigation.rs`, `src/evidence.rs`, `src/replay.rs`, `src/assistant.rs`
- `src/storage.rs`, `src/app.rs`, `src/ui/pages/investigation.rs`, `src/cli.rs`
- `src/lib.rs`, `src/ui_state.rs`, `src/ui/assets.rs`, `src/ui/pages.rs`
- `locales/en.json`, `locales/ro.json`
- `docs/` (0.7.0 methodology and release documentation)

## Architectural decisions

- Additive SQLite v6 migration; existing recordings/snapshots are not rewritten.
- Incidents are normalized into indexed tables; bounded JSON carries evidence.
- Evidence bundles are single-document Zstandard-compressed JSON with a
  SHA-256 payload check (integrity, not authenticity).
- Detector baselines are keyed by operating context and capped.
- Robust statistics are preferred; zero variance/MAD produce explicit limits.
- No ML or language-model runtime is bundled; deterministic workflows remain whole.
- Synthetic/replayed data is always labelled.

## Remaining limitations

- No bundled local language model; the assistant is deterministic.
- Correlations are not causal and have no calibrated confidence.
- Aggregate rebuilds are explicit, not continuous.
- No evidence-bundle signature.
- Chart cursors are shared within a chart, not synchronized across separate charts.
- Screen-reader output, real IME engine behavior and the `MinimizeToTray` window
  call remain platform blockers.
- No Windows/macOS/FreeBSD collectors.
- No 0.7.0 remote CI run was executed in this session; local equivalents passed.
- Physical-hardware verification of the new investigation workflows was limited
  to the isolated GPUI soak; synthetic and unit tests cover the analysis paths.

## Next concrete steps for a fresh session

1. Run `git status` and preserve any uncommitted release changes.
2. Re-run the verification commands in `docs/milestone-checklist.md`.
3. If continuing beyond 0.7.0, synchronize cursors across investigation charts,
   add continuous aggregate maintenance, and add a signature/attestation design
   for evidence bundles before claiming them.
