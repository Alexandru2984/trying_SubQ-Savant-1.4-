# Changelog

All notable changes to HardwareScope are documented here. The project follows
semantic versioning for its own application releases while the persisted
database uses an independent schema version.

## 0.7.0

### Added

- Bounded statistical anomaly detection with rolling mean, variance, standard
  deviation, exponential moving average, median, median absolute deviation,
  robust z-scores, percentile baselines, abrupt-change and trend detection.
- Hysteresis, minimum duration, cooldown, recovery, per-metric profiles and
  explicit handling of missing, stale, invalid, duplicate, out-of-order and
  counter-reset samples.
- Operating-context baselines for power source, workload class, thermal state
  and startup/suspend-resume, with deterministic context keys.
- Unified incident timeline with evidence classes, provenance, conservative
  deduplication/grouping, severity and resolution filters, and bounded storage.
- Historical telemetry correlation with bounded lag search and explicit
  non-causal limitations.
- Evidence-linked investigation diagnoses for thermal, memory, storage,
  battery and sensor-disappearance scenarios.
- SQLite schema v7: incidents, incident events, diagnoses and multi-resolution
  metric aggregates, plus triggers that continuously maintain the 60 s
  resolution from recording writes. Existing 0.6.0 databases migrate additively.
- Background aggregate rebuilding from the History workspace, preserving
  minimum, maximum, mean, sample/missing counts and a bounded p95.
- Investigation workspace with incident list, synchronized multi-metric chart
  cursors, timeline, evidence, diagnoses, acknowledge/resolve actions, replay
  controls, assistant, and evidence-bundle export/import.
- Portable evidence bundles: versioned JSON compressed with Zstandard,
  SHA-256 payload integrity, privacy redaction, bounded import validation and
  text/JSON/CSV/HTML rendering.
- Deterministic replay with seeking, speed control, pause/resume, event
  navigation, anomaly re-running, detection-configuration comparison and
  labelled synthetic regression scenarios.
- Deterministic evidence-grounded local assistant and structured draft
  validation. No language-model runtime is bundled.
- CLI commands `replay` and `evidence`.
- Anomaly sensitivity setting and manual baseline reset.

### Changed

- The application version is 0.7.0 and the SQLite schema version is 6.
- The navigation workspace now has 17 sections, including Investigation.
- Notification and sidebar settings now dispatch to their actual actions.

### Security and privacy

- Evidence bundles redact personal paths and network identifiers by default.
- Imported bundles are treated as untrusted data and cannot execute commands
  or change configuration.
- No telemetry, accounts, cloud services or network access were added.

### Known limitations

- Anomaly profiles are statistical heuristics, not manufacturer limits.
- Correlations are temporal associations, not causal findings.
- No local language model is bundled; the assistant is deterministic.
- Evidence-bundle hashes detect corruption/tampering but are not signatures.
- The 60 s aggregate resolution is continuous; exact p95 and other resolutions
  still require an explicit rebuild.
- Windows, macOS and FreeBSD collectors remain unimplemented.
