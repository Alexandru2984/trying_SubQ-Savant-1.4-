# Checkpoint

## Milestone

HardwareScope **1.1.0-dev** on branch `development/1.1.0` (from the verified
1.0.0-rc.1 baseline). `main` is untouched.

## Phase A — identity and configuration snapshots

Implemented:

- `src/configuration.rs`: versioned, bounded `ConfigurationSnapshot` built from
  real read-only inventory and telemetry. Components carry stable or explicitly
  session-local identity, bounded attributes with `Availability` and a source,
  and provenance. Diffing reports additions, removals, attribute/availability
  changes, categories, before/after evidence, and `Observed` versus `Uncertain`
  certainty when a subsystem could not be enumerated.
- Storage schema v12 (`configuration_snapshots`) with canonical SHA-256
  deduplication, bounded listing, revalidated loads, deterministic diff lookup
  and pruning. Additive transactional migration from v11.
- CLI `configuration capture|list|show|diff` with text and JSON output.

Important files: `src/configuration.rs`, `src/storage.rs`, `src/cli.rs`,
`src/lib.rs`, `tests/configuration_cli.rs`, `docs/configuration-snapshots.md`.

Tests executed:

```text
cargo test --locked --lib configuration::                 4 passed
cargo test --locked --lib storage::tests:: (focused)      63 passed
cargo test --locked --test configuration_cli              2 passed
```

Known limitations: topology edges are not yet persisted with per-edge
provenance; profiles, diagnostic rules, GPUI workspaces and evaluation dataset
are not implemented yet.

## Next actionable step

Phase B: versioned behavioral profile model with robust statistics, coverage,
confidence limitations and lifecycle states, persisted with migration tests.

## External owner-dependent gates

Real multi-machine HA, privileged ACPI/SMBIOS, physical desktop acceptance,
external FirmwareScope changes, licensing, signing, public distribution and
final 1.0.0 promotion. Not claimed, not retried.
