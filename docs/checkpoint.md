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

- `src/profile.rs`: context-aware `ProfileKey`; measurement-based workload and
  power classification; `RobustSummary` (median, MAD, IQR, p05/p95, EWMA,
  coverage, zero variance, effective scale); qualitative `Confidence` with
  explicit reasons; `ProfileLifecycle`; explicit `DriftCandidate`; compatibility
  checked `ProfileComparison`.
- Baselines are never silently redefined: drift is a candidate until explicitly
  confirmed; confirmed changes become the accepted baseline; invalidated and
  superseded profiles are unusable.
- Local history schema v13 with per-revision rows, digest dedupe, key+revision
  uniqueness, bounded queries and pruning.
- Additive migration from v12 preserves recordings.

Important files: `src/configuration.rs`, `src/profile.rs`, `src/storage.rs`,
`src/cli.rs`, `src/lib.rs`, `tests/configuration_cli.rs`,
`docs/configuration-snapshots.md`, `docs/behavioral-profiles.md`.

Tests executed (full suite):

```text
cargo test --locked
  passed=876 failed=0 ignored=1
```

Known limitations: automatic profile maintenance from the recording stream is
not wired yet; workload classification is a coarse heuristic; diagnostic rules,
GPUI workspaces, longitudinal trends and evaluation dataset are pending.

## Next actionable step

Phase C: deterministic explainable diagnostic engine (`src/diagnostics.rs`
extension or a new bounded rule module) with declared prerequisites, evidence,
contradictions, missing evidence, abstention and confidence rationale.

## External owner-dependent gates

Real multi-machine HA, privileged ACPI/SMBIOS, physical desktop acceptance,
external FirmwareScope changes, licensing, signing, public distribution and
final 1.0.0 promotion. Not claimed, not retried.
