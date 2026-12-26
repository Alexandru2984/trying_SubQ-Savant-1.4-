# Milestone 1.2.0-dev checklist

Target: **HardwareScope 1.2.0-dev** — Advanced Energy, Thermal and Efficiency
Intelligence.
Baseline: verified `development/1.1.0` (`2f2e89c`), not `main`.
Development branch: `development/1.2.0`.

| Phase | Scope | Status | Completion criterion |
| --- | --- | --- | --- |
| A | Branch recovery and baseline | Done | `development/1.1.0` verified at `2f2e89c`, `main` preserved, `development/1.2.0` created, version `1.2.0-dev` |
| B | Unified energy/power model | Implemented (core) | Units, domains, provenance, quality, counter semantics, trapezoidal integration, real powercap/battery/GPU collectors and schema v14 persistence with tests |
| C | Energy profiles and battery analysis | Implemented (core) | CPU/GPU/battery/platform profiles, longitudinal capacity, charge/discharge windows, conditional runtime estimates |
| D | Thermal intelligence | Implemented (core) | Heating/cooling/recovery windows, comparable-workload analysis, observed throttling indicators with confidence |
| E | Efficiency analysis | Implemented (core) | Joules/operation, performance per watt, idle baselines, repeatability, explicit missing prerequisites |
| F | Explainable energy/thermal diagnostics | Implemented (core) | Versioned rules with evidence, contradictions, missing evidence, confidence and limitations |
| G | Native GPUI workspaces | Implemented (core) | Energy, Thermal Intelligence, Battery Analytics and Efficiency Comparison with interactive charts and bounded background queries |
| H | Integration and evaluation | Partly implemented: incidents and evidence bundles; fleet views pending | Existing profile/incident/benchmark/configuration/evidence/fleet/firmware integration; deterministic numerical dataset with measured errors and diagnostic metrics |
| I | Performance, endurance and packaging | Pending | Measurements, endurance/fault tests, full gate, pushed development branch, CI status and 1.2.0-dev artifact |

## Baseline notes

- Previous branch `development/1.1.0` is published at `origin/development/1.1.0`
  (`2f2e89c`).
- Unrelated in-progress association work from 1.1.0 is preserved in
  `git stash` (`WIP association analysis (1.1.0): CLI lag test failing`).
- `main` was not the baseline. It was fast-forwarded to this branch after the
  audit recorded in `docs/checkpoint.md`.

## External owner-dependent gates (non-blocking)

Real multi-machine HA, privileged ACPI/SMBIOS collection, unavailable hardware
sensors, physical battery calibration, external power-meter verification,
physical desktop accessibility acceptance, external FirmwareScope changes,
licensing, production signing, public distribution and final 1.0.0 promotion.

## Recovery

1. Read `AGENTS.md`, this checklist and `docs/checkpoint.md`.
2. Check `git status` on `development/1.2.0`; preserve unrelated files.
3. Run focused tests, then the full suite.
4. Continue with the next pending phase.
