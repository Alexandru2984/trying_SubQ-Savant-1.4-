# Behavioral profiles

HardwareScope 1.1.0 development adds versioned behavioral profiles: bounded
descriptions of how one metric of one component behaved during a documented
observation period. Implementation: `src/profile.rs`; persistence: local history
schema v13.

## Context-aware keys

A profile is only comparable when its whole key matches:

```text
component_id · metric_id · unit · workload context · power context
```

Workload context is classified from measurements only, never from process
names: CPU ≥ 70 %, GPU utilization ≥ 70 %, storage ≥ 50 MiB/s or ≥ 70 %
utilization, memory used ≥ 85 % or memory pressure `some avg10` ≥ 10. Several
simultaneous signals become `Mixed`; no signal with low CPU becomes `Idle`;
otherwise the context is `Unknown`. Power context comes from reported
battery/AC state and is `Unknown` when nothing is reported. Thresholds are
constants in the module.

## Robust statistics

Nearest-rank percentiles without interpolation:

| Field | Definition |
| --- | --- |
| `median` | p50 |
| `mad` | median absolute deviation from the median (raw) |
| `iqr` | p75 − p25 |
| `p05`, `p95` | nearest-rank tails |
| `mean` | arithmetic mean of valid observations |
| `ewma` | exponential moving average, α = 0.2, chronological |
| `effective_scale` | `1.4826 × MAD`, else `IQR / 1.349`, else none |

Missing values are counted, not dropped silently. Non-finite values are
treated as missing and recorded as a limitation. Zero variance is explicit.
Memory is bounded by the observation window; only the most recent
`MAX_SAMPLES` (200,000) observations are considered, and the omitted count is
recorded.

## Confidence

Qualitative only (`Insufficient`, `Low`, `Medium`, `High`) with explicit
reasons: few samples, low coverage, zero variance, short period, missing/mixed
workload context, no baseline, drift candidate. No numerical probability of a
hardware failure is produced.

## Lifecycle

```text
InsufficientObservations → Initial → Established
Established + significant shift → CandidateDrift
CandidateDrift --(explicit confirm)--> ConfirmedChange
any --(explicit)--> Superseded | Invalidated
```

A drift candidate requires a median shift of at least 3 robust sigma against
the baseline (or any sustained difference when the baseline had zero variance).
An abnormal observation set never silently becomes the new normal: confirmation
is explicit, and a confirmed change is accepted as the next baseline. Invalidated
and superseded profiles are never usable baselines.

## Comparison

`BehavioralProfile::compare` refuses to compare different components, metrics,
units, workload contexts or power contexts. It reports the median delta,
relative change, MAD ratio and coverage delta only when compatible.

## Storage (schema v13)

```sql
CREATE TABLE behavioral_profiles (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    component_id TEXT NOT NULL, metric_id TEXT NOT NULL, unit TEXT NOT NULL,
    workload TEXT NOT NULL, power TEXT NOT NULL, revision INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL, lifecycle TEXT NOT NULL,
    confidence TEXT NOT NULL, valid_samples INTEGER NOT NULL,
    median REAL, mad REAL, digest TEXT NOT NULL UNIQUE,
    payload_json TEXT NOT NULL,
    UNIQUE(component_id, metric_id, unit, workload, power, revision)
);
```

- Every revision is kept until pruning, so historical baselines are inspectable.
- Identical documents are deduplicated by digest; a different document claiming
  the same key+revision is rejected, not silently overwritten.
- Payloads are revalidated on load; a corrupt row is an explicit error.
- `prune_behavioral_profile_revisions(keep_per_key)` bounds growth.
- The v12 → v13 migration is additive and transactional.

## Category coverage

One profile model covers CPU, GPU, memory, storage, battery, thermal and power
metrics; the category is carried by the metric id, unit and context key rather
than by separate implementations. A test matrix builds a profile for each of
GPU utilization, memory usage, storage latency, battery charge, CPU temperature
and CPU power, verifies the unit/context are preserved and the document round
trips, and asserts that profiles of different categories are never compared as
if they measured the same thing.

## Known limitations

- Profiles are built from caller-supplied observations; automatic per-metric
  profile maintenance from the recording stream is not wired yet.
- Workload classification is a coarse measurement-based heuristic; it cannot
  claim application identity.
- Nearest-rank percentiles are not interpolated and p95 is only available when
  the bucket fits the bounded sample set.
- Statistical drift is not a diagnosis of a hardware defect.
