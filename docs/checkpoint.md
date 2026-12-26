# Checkpoint

## Milestone

HardwareScope **1.2.0-dev** on branch `development/1.2.0`, created from the
verified `development/1.1.0` baseline (`2f2e89c`). After the audit below the
branch was merged into `main`, always with a fast-forward after a successful CI
run. `1.2.0-dev` is a development version, not a release.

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
- Real read-only collectors: powercap/RAPL domains (counter maximum preserved,
  unreadable domains explicit), battery power and remaining/full/design energy
  (exact Wh-to-J), GPU power per device with explicit unavailable states.
- Local history schema v14 (`energy_observations`) with digest deduplication,
  bounded listing, revalidated loads and pruning; additive migration from v13.
- Tests: exact unit conversions, constant-power analytic energy, linear ramp,
  gap exclusion and coverage, duplicates/invalid values/order, no-integration
  case, counter semantics, aggregation refusal, unavailable-to-zero prevention,
  availability mapping.

Important files: `src/energy.rs`, `src/lib.rs`, `docs/energy-model.md`,
`docs/milestone-1.2.0.md`.

Full suite: `passed=975 failed=0 ignored=2`.

## Phase C (core) — energy profiles and battery analytics

- `src/energy_profile.rs`: per-domain integrated energy/mean/peak with partial
  aggregation verdict; longitudinal battery capacity history; charge/
  discharge window segmentation with gap splitting; conditional runtime
  estimates with explicit refusals and assumptions.
- Tests: overlapping vs separable domains, unavailable power not integrated as
  zero, labelled capacity change, window merge/split, runtime estimate and
  refusal cases.
- A test exposed and fixed a real classification bug: `"discharging"`
  contains `"charging"`, so the negative state is now checked first.
- No migration was required: capacity and windows are derived from the v14
  energy observations.

## Phase D (core) — thermal intelligence

- `src/thermal.rs`: robust median-slope thermal trends (heating/cooling/plateau)
  with sustained-change detection and gap exclusion; observed recovery windows
  (drop, duration, settled state, ambient/fan limitations); evidence-qualified
  throttling indicators that separate a hardware-reported counter from inferred
  frequency behavior and never call a frequency drop alone thermal throttling.
- Tests: spike-resistant heating/cooling/plateau, insufficient and gapped data,
  recovery windows, counter-reported vs inferred vs insufficient throttling.
- No migration required; the module consumes observed temperature samples.

## Phase E (core) — efficiency and energy/thermal rules

- `src/efficiency.rs`: performance per watt, joules per operation, operations
  per joule, throughput and mean power from one compatible window, with explicit
  missing prerequisites; idle baseline with median/MAD/variability and
  qualitative assessment.
- `src/energy_diagnosis.rs`: three evidence-driven rules with abstention –
  sustained power change, battery capacity change, thermal recovery regression.
  Findings carry evidence, candidates, confidence and limitations; none claims a
  hardware defect.
- Tests: complete/incomplete efficiency windows, idle baseline states, each
  rule's finding and abstention path, determinism.
- CI: runs `50831557472` and `50833226128` succeeded; no run exists yet for the
  newest commits.

## Phase G (started) — Energy workspace state

- `src/app/energy.rs`: bounded background query over persisted energy
  observations, cancellation/generation handling, explicit
  idle/loading/ready/empty/failed states, stale detection, domain-kind and text
  filtering, and distinct-domain listing.
- Wired into the application: requested on navigation to the Power page and
  polled by the ticker.
- Tests: worker load/filter, missing database and empty database.
- The Power page now renders the Energy panel: domain filter, measurement-quality summary, bounded observation list and an interactive power chart (`energy-observations`) with hover/zoom/pan/freeze/reset.
- GPUI test `energy_workspace_renders_with_interactive_chart` covers rendering and chart-state dispatch.

## Distribution artifact

- `dist/hardwarescope-1.2.0-dev-linux-x86_64.tar.gz` with adjacent `.sha256`,
  rebuilt from code commit `182c6ff`.
- 25,822,811 bytes; SHA-256 `13179fd28d689bd547b3857c9d48d68b82068b26afd0e368ffe6eb6f9d6ce828`.
- Extraction, `--version` (`1.2.0-dev`) and inner `SHA256SUMS` verified; archive
  creation reproducible from the same binaries (two tar runs byte-identical).
  Executable bit-for-bit reproducibility is not claimed.


## CI

- Run `50831557472` (`c7e2735`): success.
- Run `50833226128` (`3f0f47e`): success.
- Run `50838611127` (`391f452`): dispatched, in progress at checkpoint time;
  its conclusion must be read from GitHub and is not assumed.

## Final 1.2.0-dev qualification evidence

- Endurance (release, explicit `--ignored`): `cycles=2000 elapsed_s=10.29
  rss_delta_bytes=2121728 db_bytes=2588672 findings_seen=1801`; the loop covers
  profile build/persist, diagnosis, trends and timeline assembly.
- Distribution: `dist/hardwarescope-1.2.0-dev-linux-x86_64.tar.gz`, 25,829,136
  bytes, SHA-256 `74d9a59afdd636f4535b4cb0680bd364297efab21db40c941ba796ca0cdf03cd`;
  extraction, three version reports and inner checksums verified; archive
  creation reproducible from the same binaries.
- CI: run `50855732441` for `d856beb` completed with conclusion `success`.
  Earlier runs `50831557472` and `50833226128` also succeeded. No run covers
  the later commits (`0a31778`, `182c6ff`, `2d2a376`).

## Remaining integration gaps

- Recorded power and temperature are compared around a stored incident and
  exported with it. They do not yet feed the diagnoses of the incident.
- The fleet page shows the newest power reading of every source of a host. There
  is no energy history or total for the fleet.
- Numerical evaluation is a local dataset (12/12 cases), not physical
  calibration.

## Latest local gate and artifact (1.2.0)

- Full gate: `cargo test --locked` -> 989 passed, 0 failed, 2 ignored;
  Clippy and formatting clean.
- Archive from code commit `5380dd9`:
  `dist/hardwarescope-1.2.0-dev-linux-x86_64.tar.gz`, 25,860,565 bytes,
  SHA-256 `e6541f836df95911d1ee0ea685a8b7cbc933db3b777ed519dddecdf6529fe9d1`;
  extraction, version report and inner checksums verified; archive creation
  reproducible from the same binaries (executable reproducibility not claimed).
- CI: run `50859191541` for `5380dd9` completed with conclusion `success`.
  Run `50855732441` for `d856beb` also succeeded.

## CI for the 1.2.0 head

- Run `50862052457` for `3610602`: completed with conclusion `success`.
- Runs `50859191541` (`5380dd9`) and `50855732441` (`d856beb`) also succeeded.

## Audit of the 1.2.0 branch

- Scope: fleet layer, storage, collectors, exports, redaction, desktop state and
  interface text. The fixes and the upgrade notes are listed in `CHANGELOG.md`.
- Gate on the audited code: 1059 tests passed, 0 failed, 2 ignored; Clippy clean
  for all targets, for the headless binaries and with `gpu-compute`; rustdoc
  clean with `-D warnings`; release build and headless smoke runs passed.
- Checked on a physical machine (AMD CPU and GPU, NVIDIA discrete GPU): NVML
  telemetry matches its PCI device. With the desktop application running, the
  NVIDIA GPU suspended after about 20 seconds; before the change it stayed
  awake for the whole run.
- The desktop application was started on a virtual display with software
  rendering. During the audit only the Overview page was inspected visually.
- Not verified on hardware: Intel throttle counters, removable FAT and exFAT
  media, a fleet of several physical hosts.

Open points:

- Exported documents and the evidence names of correlations are not localized.
- An alert that ends while its notification waits is announced only as
  recovered.

## Next actionable step

Phase I of `docs/milestone-1.2.0.md` is done for the local machine, see
`docs/performance-1.2.0-dev.md`. Before a release, still needed:

- a run over several days on the recording, the agent and the collector;
- a fleet of several physical hosts;
- a visual inspection of the pages that were not opened yet.

Gate on `cd477fe`: 1078 tests passed, 0 failed, 2 ignored; formatting, Clippy
(all targets, headless, `gpu-compute`) and rustdoc clean. The Overview and
Investigation pages were inspected on a virtual display.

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
