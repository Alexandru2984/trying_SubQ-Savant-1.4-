# Checkpoint

## Milestone

HardwareScope **1.2.0-dev** on branch `development/1.2.0`, created from the
verified `development/1.1.0` baseline (`2f2e89c`). `main` is untouched and is
not the baseline.

Previous milestone summary: 1.1.0-dev delivered configuration snapshots,
behavioral profiles, seven evidence-driven rules, longitudinal trends, a system
event timeline, native Profiles/Trends/Comparison/Diagnostics/Topology
workspaces with interactive charts, measured synthetic evaluation and a
checksummed local archive.

## Phase A — branch recovery (done)

- Verified `development/1.1.0` at `2f2e89c` and `origin/development/1.1.0`.
- Preserved `main` and all previous branches.
- Preserved unfinished 1.1.0 association work in
  `git stash` (`WIP association analysis (1.1.0): CLI lag test failing`).
- Created `development/1.2.0`; bumped to `1.2.0-dev`.

## Phase B — unified energy/power model (core implemented)

- `src/energy.rs`: explicit power/energy units with exact conversions;
  measurement domains and overlap-aware aggregation verdicts; measurement
  kinds; quality states extending availability; provenance; explicit
  uncertainty; `Measurement` constructors that never turn unavailable data into
  zero; cumulative-counter semantics distinguishing increase, documented wrap
  and ambiguous reset; bounded trapezoidal integration that skips unobserved
  gaps, deduplicates timestamps, sorts out-of-order input and reports coverage,
  segments, gaps, skipped intervals, method and limitations.
- Tests: exact unit conversions, constant-power analytic energy, linear ramp,
  gap exclusion and coverage, duplicates/invalid values/order, no-integration
  case, counter semantics, aggregation refusal, unavailable-to-zero prevention,
  availability mapping.

Important files: `src/energy.rs`, `src/lib.rs`, `docs/energy-model.md`,
`docs/milestone-1.2.0.md`.

## Next actionable step

Phase C: connect real read-only power/energy sources to `Measurement`
(RAPL/powercap CPU, battery power/energy, GPU power where reported), persist
bounded energy observations with an additive migration, and build
longitudinal battery capacity/charge windows with deterministic tests.

## CI

- `development/1.2.0` is published at `origin/development/1.2.0`.
- The existing CI workflow was extended with an additive `workflow_dispatch`
  trigger (no gate removed) and dispatched for this branch.
- Run `50831557472` (commit `c7e2735`) was in progress when this checkpoint was
  written; its conclusion must be read from GitHub, not assumed.

## External owner-dependent gates

Real multi-machine HA, privileged ACPI/SMBIOS, unavailable hardware sensors,
physical battery calibration, external power-meter verification, physical
desktop acceptance, external FirmwareScope changes, licensing, signing, public
distribution and final 1.0.0 promotion. Not claimed, not retried.
