# Longitudinal trends and repeatability

HardwareScope 1.1.0 development adds longitudinal views over the persisted
behavioral profile revisions (schema v13). Implementation: `src/trends.rs` and
`bench_suite::repeatability`; CLI: `hardwarescope trend`.

## Why trends are derived, not stored again

A trend is a deterministic function of persisted profile revisions and, when
available, a configuration diff. Storing it a second time would duplicate
evidence, could drift from its source and would grow without bound. The trend is
therefore rebuilt on demand from bounded queries and is always reproducible from
the same rows.

## Trend model

Each trend has a context-aware `ProfileKey` and bounded `TrendPoint`s:

| Field | Meaning |
| --- | --- |
| `revision`, `at_ms` | Which baseline revision and when |
| `median`, `mad` | Robust location and spread |
| `coverage_percent`, `valid` | How complete the window was |
| `confidence`, `lifecycle` | Qualitative confidence and profile state |
| `shifted` | Whether this revision exceeded the shift threshold |
| `deviation` | Robust z-score, when the reference spread was non-zero |

The reference is the oldest usable baseline with a median. A revision is
shifted when it is at least 3 robust sigma from the reference. With a
zero-variance reference any sustained difference counts and the limitation is
explicit.

State:

- `Insufficient` — fewer than two usable revisions.
- `Stable` — no shifted revision.
- `TemporaryDeviation` — one or two consecutive shifted revisions.
- `PersistentChange` — at least three consecutive shifted revisions.

Direction (`Rising`, `Falling`, `Flat`, `Unknown`) and relative change are
reported with the state. A persistent shift is a **statistical indicator**, not
a prediction of failure or proof of a defect.

## Configuration-change association

Markers come from a `ConfigurationDiff` and are attached only when the changed
component matches the trend component or is the system environment. Every
marker carries the note *"temporal association only; not evidence of
causation"*. Proximity in time is never presented as cause.

## Benchmark repeatability

`bench_suite::repeatability(&[f64])` reuses the existing `variability`
statistics and adds:

- assessment by coefficient of variation: `Insufficient` (< 3 runs),
  `Stable` ≤ 2 %, `Moderate` ≤ 5 %, `Noisy` ≤ 15 %, `Unstable` > 15 %,
- outlier indices using a median ± 3 × 1.4826 × MAD fence, falling back to
  mean ± 2 standard deviations when MAD is zero,
- spread percent `(max − min) / median × 100`,
- explicit notes. No benchmark safety limit is changed.

## Bounded queries and CLI

```bash
hardwarescope trend [--database PATH] [--limit N] [--json]
```

- Distinct keys: at most 1,000, newest first.
- Revisions per key: at most 1,000.
- Trend points: at most 1,000.
- Configuration markers: at most 100.

## Known limitations

- Revisions only exist when profiles are built and saved; automatic maintenance
  from the recording stream is not wired yet.
- Configuration association uses the latest two persisted snapshots.
- Trend statistics do not model seasonality or workload changes beyond the
  profile context key.
