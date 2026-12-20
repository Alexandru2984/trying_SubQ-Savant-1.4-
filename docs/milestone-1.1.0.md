# Milestone 1.1.0-dev checklist

Target: **HardwareScope 1.1.0-dev** — Advanced Hardware Diagnostics and
Behavioral Intelligence.
Baseline: verified 1.0.0-rc.1 (`b802df1`/`d2a41a7` on `main`).
Development branch: `development/1.1.0`. `main` is preserved.

| Phase | Scope | Status | Measurable completion criterion |
| --- | --- | --- | --- |
| A | Hardware identity, topology and configuration snapshots | In progress | Versioned snapshot model, stable/session-local identity, persisted schema with migration test, deterministic diff with uncertain-removal handling, CLI workflow |
| B | Behavioral profiles and robust baselines | Pending | Versioned profile model with coverage/confidence, independent statistical tests, context separation, lifecycle states |
| C | Explainable diagnostic engine | Pending | Deterministic rules with prerequisites, evidence/contradiction/missing evidence, abstention, confidence rationale |
| D | Longitudinal trends and comparison | Pending | Persisted trends, drift detection, benchmark repeatability, configuration/performance association without causal claims |
| E | Native GPUI workspaces | Pending | Diagnostics, topology, profiles, trends and comparison pages with background queries and unavailable-data states |
| F | Integration and evaluation | Pending | Recording/incident/benchmark/evidence/fleet/firmware integration; versioned synthetic dataset with precision/recall/latency |
| G | Performance, qualification and packaging | Pending | Startup/sampling/query/profile/evaluation latency, endurance and fault tests, full gate, reproducible local 1.1.0-dev artifact |

## Phase A evidence (current)

- `src/configuration.rs`: bounded `ConfigurationSnapshot`, `Component`,
  `Attribute`, `IdentityScope`, `ConfigurationDiff`, `ChangeKind`,
  `ChangeCategory`, `ChangeCertainty`.
- Storage schema v12 with `configuration_snapshots`, digest deduplication,
  bounded listing, revalidated loads, diff lookup and pruning.
- Migration from v11 preserves recordings.
- CLI `configuration capture|list|show|diff`.
- Tests: snapshot determinism/privacy/bounds, identity scope, diff categories,
  uncertain removal, dedupe/diff/prune, corrupt payload, v11 migration, CLI
  round trip.

## External owner-dependent gates (non-blocking)

Real multi-machine HA, privileged ACPI/SMBIOS collection, physical desktop
accessibility acceptance, external FirmwareScope changes, licensing, production
signing, public distribution and final 1.0.0 promotion.

## Recovery

1. Read `AGENTS.md`, this checklist and `docs/checkpoint.md`.
2. Check `git status` on `development/1.1.0`; preserve unrelated files.
3. Run the focused module tests, then the full suite.
4. Continue with the next pending phase in the checkpoint.
