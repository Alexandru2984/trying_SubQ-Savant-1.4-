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

## Phase C — explainable diagnostics (core implemented)

- `src/diagnosis.rs`: deterministic evidence-driven rules with declared
  prerequisites, supporting/contradicting/missing evidence, abstention,
  candidate explanations with alternatives, qualitative confidence and
  limitations. Rules: thermal deviation, storage latency increase, memory
  pressure, benchmark throughput regression.
- CLI `diagnose [--database PATH] [--json]`.
- Never labels a statistical deviation a hardware failure.

Important files: `src/configuration.rs`, `src/profile.rs`, `src/diagnosis.rs`,
`src/storage.rs`, `src/cli.rs`, `src/lib.rs`, `tests/configuration_cli.rs`,
`tests/diagnosis_cli.rs`, `docs/configuration-snapshots.md`,
`docs/behavioral-profiles.md`, `docs/diagnostic-engine.md`.

Tests executed (full suite):

```text
cargo test --locked
  passed=885 failed=0 ignored=1
```

Known limitations: cross-metric lag analysis, longitudinal trends, GPUI
workspaces and the evaluation dataset are pending.

## Next actionable step

Phase D: longitudinal health trends, configuration-change association and
benchmark repeatability analysis without predictive failure probabilities.

## External owner-dependent gates

Real multi-machine HA, privileged ACPI/SMBIOS, physical desktop acceptance,
external FirmwareScope changes, licensing, signing, public distribution and
final 1.0.0 promotion. Not claimed, not retried.
