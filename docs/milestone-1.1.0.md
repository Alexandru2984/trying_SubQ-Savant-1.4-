# Milestone 1.1.0-dev checklist

Target: **HardwareScope 1.1.0-dev** — Advanced Hardware Diagnostics and
Behavioral Intelligence.
Baseline: verified 1.0.0-rc.1 (`b802df1`/`d2a41a7` on `main`).
Development branch: `development/1.1.0`. `main` is preserved.

| Phase | Scope | Status | Measurable completion criterion |
| --- | --- | --- | --- |
| A | Hardware identity, topology and configuration snapshots | Implemented (core) | Versioned snapshot model, stable/session-local identity, topology edges with provenance/certainty/time, persisted schema with migration test, deterministic diff with uncertain-removal handling, CLI workflow |
| B | Behavioral profiles and robust baselines | Implemented (core) | Versioned profile model with coverage/confidence, independent statistical tests, context separation, lifecycle states and persisted revisions |
| C | Explainable diagnostic engine | Implemented (core) | Seven deterministic rules (thermal, storage latency, memory pressure, benchmark regression, frequency reduction, GPU utilization shift, power increase) with prerequisites, evidence/contradiction/missing evidence, abstention and confidence rationale; CLI integration |
| D | Longitudinal trends and comparison | Implemented (core) | Trend states, persistence detection, configuration association, benchmark repeatability and bounded queries |
| E | Native GPUI workspaces | Implemented (core) | All five requested areas exist natively: Diagnostics (live + evidence-based findings that can be recorded into the incident store), Hardware Topology, Behavioral Profiles, Health Trends and Comparison; Comparison covers profile revisions, configuration snapshots, benchmark runs and diagnostic findings. Physical accessibility acceptance remains external |
| F | Integration and evaluation | Implemented (core) | Versioned synthetic dataset with measured event-level metrics, aligned timeline rendered in the Diagnostics workspace, optional diagnostic evidence-bundle section, incident event conversion with explicit insertion, fleet diagnostic summary, documented real local observation campaign, FirmwareScope conformance and optional diagnostic-metadata extension re-verified |
| G | Performance, qualification and packaging | Implemented (core) | Startup, GPUI state-load, fleet-summary, evaluation and 10.3 s intelligence endurance measurements recorded; full gate passed; `dist/hardwarescope-1.1.0-dev-linux-x86_64.tar.gz` produced with adjacent SHA-256; CI not run because the development branch is local-only |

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

## Phase B evidence (current)

- `src/profile.rs`: `ProfileKey` (component, metric, unit, workload, power),
  measurement-based `classify_workload`/`classify_power`, `RobustSummary`
  (median, MAD, IQR, p05/p95, EWMA, coverage, zero variance, effective scale),
  qualitative `Confidence` with reasons, `ProfileLifecycle`, explicit
  `DriftCandidate` and `ProfileComparison`.
- Storage schema v13 with `behavioral_profiles` revisions, digest
  deduplication, key/revision uniqueness, bounded queries and pruning.
- Migration from v12 preserves recordings.
- Tests: independent robust-statistics expectations, sparse/non-finite input,
  EWMA, context classification, lifecycle transitions, zero-variance drift,
  comparison incompatibility, format round trip, oversized input bounding,
  persistence/dedupe/prune, conflicting revision rejection, corrupt payload and
  v12 migration.

## Phase C evidence (current)

- `src/diagnosis.rs`: deterministic engine with four v1 rules (thermal
  deviation, storage latency increase, memory pressure, benchmark throughput
  regression), supporting/contradicting/missing evidence, abstention,
  candidate explanations with alternatives, qualitative confidence and
  limitations.
- CLI `diagnose [--database PATH] [--json]`.
- Tests: finding generation, abstention without baseline or with sparse data,
  storage latency, memory pressure present/quiet/unavailable, benchmark
  regression and incompatibility, determinism and rule counting, plus three
  end-to-end CLI tests.

## Phase D evidence (current)

- `src/trends.rs`: bounded `MetricTrend` from stored revisions, `TrendState`
  (insufficient/stable/temporary/persistent), direction and relative change,
  zero-variance limitation, configuration markers explicitly labelled as
  temporal associations.
- `bench_suite::repeatability`: qualitative repeatability from coefficient of
  variation plus robust outlier indices, reusing existing variability
  statistics.
- CLI `trend [--database PATH] [--limit N] [--json]`.
- Tests: stable/temporary/persistent chains, insufficient revisions,
  zero-variance reference, association labelling, bounded/deduplicated points,
  repeatability stable/noisy/insufficient, outlier indices, and two CLI tests.

## Phase F evidence (current)

- `src/evaluation.rs`: versioned dataset v1 with 12 labelled scenarios
  (positive, negative and abstention), incremental prefix replay, event-level
  TP/FP/TN/FN/abstention and detection latency.
- CLI `evaluate [--json]`.
- Measured: `scenarios=12 tp=6 fp=0 tn=4 fn=0 abstentions=2 precision=1.000
  recall=1.000 mean_latency_ms=24000 max_latency_ms=120000`.
- Tests: dataset versioning/uniqueness/labels, measured metrics, determinism,
  and a deliberately wrong label reported as a missed event.
- Engine fix: drift is now evaluated against the oldest established baseline
  (or the latest confirmed change), so sustained and gradual drift are not
  hidden by adjacent-revision comparison.

## External owner-dependent gates (non-blocking)

Real multi-machine HA, privileged ACPI/SMBIOS collection, physical desktop
accessibility acceptance, external FirmwareScope changes, licensing, production
signing, public distribution and final 1.0.0 promotion.

## Recovery

1. Read `AGENTS.md`, this checklist and `docs/checkpoint.md`.
2. Check `git status` on `development/1.1.0`; preserve unrelated files.
3. Run the focused module tests, then the full suite.
4. Continue with the next pending phase in the checkpoint.
