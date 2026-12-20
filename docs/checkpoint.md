# Checkpoint

## Milestone

HardwareScope **1.1.0-dev** on branch `development/1.1.0` (from the verified
1.0.0-rc.1 baseline). `main` is untouched.

## Phase A — identity and configuration snapshots (implemented)

- `src/configuration.rs`: bounded, versioned snapshots; stable vs explicitly
  session-local identity; attributes with `Availability` and source; topology
  capability reuse; deterministic SHA-256 digest.
- Deterministic diff with categories, before/after evidence and
  `Observed`/`Uncertain` certainty when a subsystem could not be enumerated.
- Local history schema v12 with digest dedupe, bounded listing, revalidated
  loads, diff lookup and pruning.
- CLI `configuration capture|list|show|diff`.

## Phase B — behavioral profiles (core implemented)

- `src/profile.rs`: context-aware keys, measurement-based workload/power
  classification, robust summary (median, MAD, IQR, p05/p95, EWMA, coverage,
  zero variance, effective scale), qualitative confidence with reasons,
  lifecycle states, explicit drift candidates and compatibility-checked
  comparison.
- Baselines are never silently redefined: drift is a candidate until explicitly
  confirmed; invalidated and superseded profiles are unusable.
- Local history schema v13 with per-revision rows, digest dedupe, key+revision
  uniqueness, bounded queries and pruning; additive migration from v12.

## Phase B — behavioral profiles (core implemented)

- `src/profile.rs`: context-aware keys, measurement-based workload/power
  classification, robust summary (median, MAD, IQR, p05/p95, EWMA, coverage,
  zero variance, effective scale), qualitative confidence with reasons,
  lifecycle states, explicit drift candidates and compatibility-checked
  comparison.
- Local history schema v13 with per-revision rows, digest dedupe, key+revision
  uniqueness, bounded queries and pruning; additive migration from v12.

## Phase C — explainable diagnostics (core implemented)

- `src/diagnosis.rs`: deterministic evidence-driven rules (thermal deviation,
  storage latency increase, memory pressure, benchmark throughput regression)
  with declared prerequisites, supporting/contradicting/missing evidence,
  abstention, candidate explanations with alternatives, qualitative confidence
  and limitations. Never labels a statistical deviation a hardware failure.
- CLI `diagnose [--database PATH] [--json]`.

## Phase D — longitudinal trends (core implemented)

- `src/trends.rs`: trends derived deterministically from persisted profile
  revisions (not stored again); `Insufficient`/`Stable`/`TemporaryDeviation`/
  `PersistentChange`, direction, relative change, zero-variance limitation and
  configuration markers labelled as temporal associations only.
- `bench_suite::repeatability`: CV-based assessment plus robust outlier
  indices, reusing existing variability statistics.
- CLI `trend [--database PATH] [--limit N] [--json]`.

Important files: `src/configuration.rs`, `src/profile.rs`, `src/diagnosis.rs`,
`src/trends.rs`, `src/bench_suite.rs`, `src/storage.rs`, `src/cli.rs`,
`tests/configuration_cli.rs`, `tests/diagnosis_cli.rs`, `tests/trend_cli.rs`,
`docs/configuration-snapshots.md`, `docs/behavioral-profiles.md`,
`docs/diagnostic-engine.md`, `docs/longitudinal-trends.md`.

Tests executed (full suite):

```text
cargo test --locked
  passed=896 failed=0 ignored=1
```

Known limitations: cross-metric lag analysis, GPUI workspaces and the
evaluation dataset are pending.

## Next actionable step

Phase E: native GPUI Diagnostics, Behavioral Profiles, Health Trends and
Comparison workspaces with bounded background queries.

## External owner-dependent gates

Real multi-machine HA, privileged ACPI/SMBIOS, physical desktop acceptance,
external FirmwareScope changes, licensing, signing, public distribution and
final 1.0.0 promotion. Not claimed, not retried.
