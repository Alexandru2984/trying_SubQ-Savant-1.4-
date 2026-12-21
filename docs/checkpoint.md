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

- `src/diagnosis.rs`: deterministic evidence-driven rules (thermal deviation,
  storage latency increase, memory pressure, benchmark throughput regression,
  CPU frequency reduction, GPU utilization shift, power consumption increase)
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

Known limitations: cross-metric lag analysis is pending; the remaining GPUI
workspaces (Comparison) and the Diagnostics evidence view are not implemented
yet.

## Phase E (core) — native Behavioral Profiles and Health Trends workspaces

- New `Page::Profiles` (`PRF`) with its own embedded icon and English/Romanian
  labels.
- `src/app/profiles.rs`: bounded background query on a worker thread, request
  generation and cancellation, stale detection, explicit
  idle/loading/ready/empty/failed states, search/lifecycle/trend filtering and
  selected-profile inspection.
- `src/ui/pages/profiles.rs`: profile list and detail panel with robust
  statistics, confidence reasons, drift candidate, compatibility-checked
  comparison, limitations and configuration markers (temporal association
  only).
- Health Trends workspace (`Page::Trends`, marker `TRD`) over the same bounded query with state/direction filters, an interactive median chart, revision evidence table and configuration associations.
- Comparison workspace (`Page::Comparison`, marker `CMP`) for profile-revision, configuration-snapshot, benchmark-run and diagnostic-finding comparison with compatibility warnings, plus an evidence-based findings panel in the Diagnostics workspace.
- Interactive baseline-vs-current charts in the Profiles and Comparison workspaces, a live CPU/pressure chart in Diagnostics and a component-count history chart in Hardware Topology, sharing the chart-state and unit-mapping helpers with Health Trends.
- GPUI navigation tests plus thirteen state/filter/worker tests across the three workspaces.

## Phase F (core) — deterministic scenario evaluation

- `src/evaluation.rs`: versioned dataset v1 with 12 labelled scenarios covering
  stable behavior, normal transitions, harmless spikes, sustained and gradual
  thermal drift, low-coverage contradiction, insufficient evidence, storage
  congestion, memory pressure (above/below), benchmark regression and
  incompatible benchmark runs.
- Incremental prefix replay measures event-level detection latency from the
  labelled onset.
- Measured: 6 TP, 0 FP, 4 TN, 0 FN, 2 abstentions, precision 1.000, recall
  1.000, mean latency 24,000 ms, max 120,000 ms. Synthetic only; no real-hardware
  accuracy is claimed.
- CLI `evaluate [--json]`.
- Engine fix: reference baseline is now the oldest established profile (or the
  latest confirmed change), so sustained and gradual drift are visible.

Tests executed (full suite):

```text
cargo test --locked
  passed=941 failed=0 ignored=2
```

## System events and diagnostic timeline (core implemented)

- `src/system_events.rs`: bounded `SystemEvent` model with deterministic ids,
  explicit source and synthetic flag, and `align()` that preserves order across
  wall-clock rollbacks (recorded offset, `Clamped`), clamps future timestamps,
  marks zero/contradictory timestamps `Uncertain`, removes duplicates and uses
  monotonic time only as corroboration.
- `build_timeline()` merges aligned events, diagnostic findings, profile
  revisions, configuration changes and benchmark markers with explicit
  `Observed`/`Derived`/`Associated`/`Uncertain` certainty, bounded to 8,192
  entries and an optional inclusive range.
- Real read-only collection: boot time from `/proc/stat` `btime`, debounced hotplug batches and the existing battery/power, network, filesystem, USB and PCIe-link detectors through a tested adapter.
- The merged timeline is rendered in the Diagnostics workspace (bounded, in-memory, search-filtered) and covered by a GPUI test.
- CLI `timeline [--database PATH] [--from MS] [--to MS] [--limit N] [--json]`,
  integrated with stored profiles, findings, configuration diffs and recent
  benchmark results.
- Tests: rollback compensation, within-tolerance jitter, future/missing
  timestamps, deterministic ids and duplicate removal, monotonic contradiction,
  merged timeline counts and ordering, range filtering, and boot-event
  determinism; plus an end-to-end CLI test.

## Integration with existing evidence (core implemented)

- Evidence bundles: optional `diagnostics` payload section with bounded findings,
  abstentions, synthetic evaluation summary and limitations; hashed separately,
  validated on import, privacy-sanitized and rendered in text/HTML. Old bundles
  without the section still validate.
- Incidents: `IncidentEvent::from_evidence_diagnosis` converts a finding into a
  derived `Diagnostic` event with candidate summary and supporting/contradicting/
  missing evidence; the Diagnostics workspace can now insert the current
  findings into the incident store explicitly.
- Fleet: read-only host detail shows a qualitative local diagnostic summary
  derived only from already-authorized collector data (availability, telemetry
  freshness, open alerts, failed services), with explicit reasons and no
  invented health score.
- Topology: every edge carries `EdgeCertainty`, a provenance string and its
  observation time; configuration snapshots persist the bounded edge list.
- Benchmarks and configuration changes already feed the diagnostic timeline.
- FirmwareScope contract re-verified: 80/80 canonical vectors and 32/32
  document cases. Bounded diagnostic metadata is attached through the
  contract's optional-extension mechanism (`diagnosticContext` payload field plus
  an optional capability), with conformance and preservation tests.
- Category-specific profile matrix test covers GPU, memory, storage, battery,
  thermal and power units/contexts and refuses cross-category comparison.

## Phase G (in progress) — performance and endurance

- Startup: settings 0.04 ms, cold/warm history database 1.41/0.28 ms, cold/warm
  fleet database 1.33/0.15 ms, inventory 47.54 ms in the latest run (an earlier
  run measured 801.92 ms; discovery is variable and is not claimed stable).
- GPUI state load: fleet 0 ms reload / 4 ms select+investigation at 100 hosts;
  firmware 0 ms at 50 platforms.
- Fleet summary: 2.90 ms → 1.51 ms per run at 100 hosts with grouped queries.
- Intelligence-layer endurance: 2,000 paced cycles, 10.33 s executed,
  +2,064,384 bytes RSS, 2,596,864 database bytes, 1,801 findings.
- Diagnostic evaluation: precision 1.000, recall 1.000, mean latency 24,000 ms
  (synthetic dataset v1).
- Details in `docs/performance-1.1.0-dev.md`.
- Distribution: `dist/hardwarescope-1.1.0-dev-linux-x86_64.tar.gz` with an
  adjacent `.sha256`; extraction and all three `--version` reports verified and
  the inner `SHA256SUMS` checked. Archive creation is reproducible (two tar
  runs byte-identical); executable bit-for-bit reproducibility is not claimed.

## Real local observation campaign

- Recorded in `docs/local-observation-1.1.0-dev.md`: 207 live metrics from 88
  sources (174 available, 22 unsupported, 11 temporarily unavailable), 181
  configuration components with 71 observed edges, 128 saved behavioral
  profiles (96 initial, 32 insufficient), 0 diagnostic findings with 3 explicit
  abstentions, 101 timeline entries, and a 12-sample capture at 3.19 s /
  16,568 KiB peak RSS.
- New CLI `profile capture|list` builds profiles from live read-only samples.
- Synthetic evaluation remains separate: precision 1.000, recall 1.000 over 12
  labelled scenarios.

## CI status

`gh` is authenticated on this machine, but `development/1.1.0` is local-only;
pushing it is an owner action and has not been done. No CI run therefore exists
for these commits. The equivalent local gates (fmt, Clippy, Rustdoc, full test
suite, headless check, package) were executed.

## Next actionable step

Produce the checksummed, reproducible 1.1.0-dev distribution archive and record
the final gate results.

Remaining GPUI workspaces (Diagnostics evidence view, Comparison), integration with recording/incidents/benchmarks/evidence/fleet/
FirmwareScope, performance/endurance qualification and 1.1.0-dev packaging.

## External owner-dependent gates

Real multi-machine HA, privileged ACPI/SMBIOS, physical desktop acceptance,
external FirmwareScope changes, licensing, signing, public distribution and
final 1.0.0 promotion. Not claimed, not retried.
