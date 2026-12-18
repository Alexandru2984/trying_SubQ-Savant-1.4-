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
- SQLite schema v7 with continuously maintained 60 s aggregates, explicit background rebuilds for other resolutions, and a History workspace build action;
- interactive Investigation workspace with synchronized multi-metric chart cursors, timeline, diagnoses, replay,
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
  library:     425 passed, 0 failed
  binary:       78 passed, 0 failed
  integration:   5 passed, 0 failed
  total:       508 passed, 0 failed

cargo clippy --locked --all-targets -- -D warnings   passed
cargo doc (RUSTDOCFLAGS=-D warnings)                 passed
cargo build --release --locked                      passed
cargo package --allow-dirty --locked                 packaged and verified
GitHub Actions CI                                  passed on 98c30e0 (run 50376501472)
```

- Isolated 180 s GPUI soak: 1.75 % computed CPU average, 202.7 MiB maximum RSS,
  zero swap, clean exit. See `docs/performance-0.7.0.md`.
- Release archive is generated outside the repository from the final commit;
  its SHA-256 is reported in the release report rather than embedded here
  (embedding it would make the archive self-referential).

## Key files

- `src/anomaly.rs`, `src/baseline.rs`, `src/incident.rs`
- `src/investigation.rs`, `src/evidence.rs`, `src/replay.rs`, `src/assistant.rs`
- `src/storage.rs`, `src/app.rs`, `src/ui/pages/investigation.rs`, `src/cli.rs`
- `src/lib.rs`, `src/ui_state.rs`, `src/ui/assets.rs`, `src/ui/pages.rs`
- `locales/en.json`, `locales/ro.json`
- `docs/` (0.7.0 methodology and release documentation)

## Architectural decisions

- Additive SQLite v6/v7 migrations; existing recordings/snapshots are not rewritten.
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
- The 60 s resolution is continuous; exact p95 and other resolutions require an explicit rebuild.
- No evidence-bundle signature.
- Screen-reader output, real IME engine behavior and the `MinimizeToTray` window
  call remain platform blockers.
- No Windows/macOS/FreeBSD collectors.
- Physical-hardware verification of the new investigation workflows was limited
  to the isolated GPUI soak; synthetic and unit tests cover the analysis paths.

## Next concrete steps for a fresh session

1. Run `git status` and preserve any uncommitted release changes.
2. Re-run the verification commands in `docs/milestone-checklist.md`.
3. If continuing beyond 0.7.0, synchronize cursors across investigation charts,
   add continuous aggregate maintenance, and add a signature/attestation design
   for evidence bundles before claiming them.
