# Development progress checkpoint

## Milestone

- Target: HardwareScope **0.7.0** — offline hardware incident investigation platform.
- Baseline: verified 0.6.0 at commit `30bc07c`.
- Current tree: uncommitted 0.7.0 foundation on `main`.
- Last known good commit: `30bc07c`.

## Completed in this working tree

- `src/anomaly.rs`: bounded rolling anomaly engine with mean/variance/std-dev,
  EMA, median, MAD, robust z-score, percentile baselines, abrupt-change and
  trend detection, hysteresis, minimum duration, cooldown, recovery, explicit
  missing/invalid/stale/counter-reset handling, metric profiles, bounded
  per-metric `AnomalyMonitor`, and deterministic event identifiers.
- `src/baseline.rs`: operating-context classification (power source, workload,
  thermal state, startup/resume) and deterministic context keys.
- `src/incident.rs`: unified event model, evidence classes, provenance,
  deduplication/merging, incident grouping, filtering, bounded store, and
  conversions from anomalies, diagnostics, correlations and alerts.
- `src/storage.rs`: additive schema v6 for incidents, incident events,
  diagnoses and multi-resolution metric aggregates; bounded incident/timeline
  queries; aggregate rebuild/query APIs; integrity check.
- `src/evidence.rs`: versioned, bounded, SHA-256-checked JSON/Zstandard evidence
  bundles with privacy redaction and untrusted-import validation.
- `src/replay.rs`: deterministic replay, seeking, speed, pause/resume, incident
  navigation, anomaly re-run, detection-configuration comparison, and eleven
  labelled synthetic regression scenarios.
- `src/investigation.rs`: bounded lagged historical correlation and
  evidence-linked diagnosis generation without numeric confidence claims.
- `src/assistant.rs`: deterministic evidence-grounded assistant plus structured
  draft validation. No local language-model runtime is bundled.
- GUI: new `Investigation` workspace with incident list, evidence timeline,
  diagnoses, acknowledge/resolve, replay controls, bundle export and import.
- CLI: `replay` (synthetic scenarios, optional detector comparison, JSON) and
  `evidence` (validate/summarize a bundle, JSON).
- The anomaly monitor is fed from live flattened metrics in `HardwareScopeApp::ingest`.

## Active development task

Wire the remaining investigation workflows into practical use:

1. Rebuild/use multi-resolution aggregates from the History workspace.
2. Add replay auto-advance to the UI ticker and richer before/during/after charts.
3. Add exported bundles to Reports and persisted investigation settings.
4. Add more deterministic fixtures (hotplug, clock discontinuity, multiple
   simultaneous incidents, false-positive avoidance) and correlation tests.
5. Update version to 0.7.0, README, CHANGELOG, architecture/storage/anomaly/
   investigation/evidence/replay/local-AI documentation.
6. Run packaging verification and prepare the final release artifact.

## Key files

- `src/anomaly.rs`, `src/baseline.rs`, `src/incident.rs`
- `src/investigation.rs`, `src/evidence.rs`, `src/replay.rs`, `src/assistant.rs`
- `src/storage.rs`, `src/app.rs`, `src/ui/pages/investigation.rs`, `src/cli.rs`
- `src/lib.rs`, `src/ui_state.rs`, `src/ui/assets.rs`, `src/ui/pages.rs`
- `locales/en.json`, `locales/ro.json`

## Architectural decisions

- Additive SQLite migration only; existing 0.6.0 recordings and snapshots remain intact.
- Incident payloads are normalized into incident/event/diagnosis tables with indexed time/component/category/severity queries.
- Evidence bundles are single-file Zstandard-compressed JSON; integrity is SHA-256 over canonical payload JSON, not a signature.
- Anomaly baselines are keyed by operating context and bounded by a least-recently-seen detector cap.
- Robust statistics are preferred; zero variance/MAD produce explicit limitations rather than division by zero.
- No ML dependency and no language-model runtime; deterministic workflows remain complete without either.
- Synthetic and replayed data are labelled and never presented as physical measurements.

## Outstanding issues

- Version is still `0.6.0`.
- Historical aggregates are implemented in storage but not yet exposed in the History UI/recording lifecycle.
- Replay UI is manual-step only; no automatic ticker-driven playback yet.
- Evidence import/export is available from Investigation, but not yet integrated into Reports or configurable privacy settings.
- Optional local AI: no model runtime is available; only the deterministic grounded assistant and draft validator are implemented.
- Physical-hardware validation of the new investigation features has not been performed in this session.
- Documentation and release metadata for 0.7.0 are not finished.

## Verified commands

```text
cargo test --locked
  library: 420 passed, 0 failed
  binary:   78 passed, 0 failed
  integration: 2 passed, 0 failed

cargo clippy --locked --all-targets -- -D warnings
  passed

cargo run --locked --quiet -- replay --scenario sustained_cpu_overload --compare
  produced one synthetic anomaly and a bounded detector comparison
```

## Acceptance criteria still open

- Practical end-to-end historical aggregate workflow.
- Fully interactive replay with synchronized charts and before/during/after views.
- Reports integration and configurable bundle privacy.
- Complete 0.7.0 documentation, localization, version bump, packaging and release verification.
- Final regression, performance and hardware-availability report.
