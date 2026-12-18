# Anomaly detection methodology

HardwareScope 0.7.0 adds a bounded statistical detector in `src/anomaly.rs`. It
consumes normalized metrics and produces explainable events. It does not encode
manufacturer thermal, voltage or power limits, and an event is not a diagnosis.

## Baseline

Each detector keeps a bounded window (sample count and maximum age) of valid
observations. Missing, invalid and stale readings never become numeric values.
From the window it computes:

- mean, population variance and standard deviation;
- median and median absolute deviation (MAD);
- nearest-rank low/high percentiles;
- exponential moving average (EMA);
- a least-squares slope for trend evidence and a consistency fraction.

The current sample is compared with the baseline that existed before it. Samples
with a severe score are quarantined from the baseline so an incident cannot
immediately normalize itself. Median/MAD are inherently resistant to a minority
of outliers. Window size, age and detector count are all bounded.

## Detection methods

| Method | Evidence |
| --- | --- |
| Robust z-score | `0.6745 * (value - median) / MAD` when MAD is non-zero |
| Z-score | `(value - mean) / standard deviation` when deviation is non-zero |
| Percentile | value outside the configured low/high percentile, with a scale from the inter-percentile spread or robust deviation |
| Abrupt change | change from the previous valid value exceeds the metric's configured step |
| Trend | consistent least-squares slope over at least five samples and one second |
| Zero-variance shift | absolute shift from the median when both MAD and standard deviation collapse |

The method with the largest threshold multiple is reported. A single spike does
not become a sustained incident unless the configuration permits it: candidates
must satisfy minimum duration and supporting-sample counts.

## Hysteresis, duration, cooldown and recovery

- Trigger threshold is `1.0` in threshold multiples.
- Recovery begins below `1.0 - hysteresis`.
- A candidate must persist for the minimum duration and supporting samples.
- A new event is suppressed during cooldown.
- Recovery requires a configured number of consecutive normal samples.
- Event identifiers are deterministic from metric, start time and method.

## Metric profiles

Profiles change direction and statistical sensitivity only:

| Profile | Direction | Typical metrics |
| --- | --- | --- |
| Utilization | high | CPU/GPU/memory/disk percentages |
| Temperature | high | hwmon/thermal-zone temperatures |
| Fan speed | both | fan RPM or fan percentage |
| Battery level | low | charge/health percentage |
| Disk latency | high | device latency and await |
| Network throughput | high | byte-rate metrics |
| Generic | high | everything else |

These are heuristics. They are not vendor limits.

## Explicit data conditions

- Missing, invalid and stale readings return no-data states; they never trigger.
- Duplicate and out-of-order timestamps are rejected and counted.
- Counter resets clear the baseline and never look like a negative spike.
- A collection gap larger than the configured maximum interrupts an active
  event and clears the candidate.
- Suspend/resume, power-source changes and thermal saturation changes select a
  new operating-context baseline; resume and manual reset discard all baselines.
- Zero MAD and zero variance are handled without division by zero and carry an
  explicit `ZeroVariance` limitation.
- Irregular sampling intervals and short baselines are reported as limitations.
- Insufficient history returns a warm-up state.

## Operating contexts

`src/baseline.rs` classifies each coherent snapshot into:

- power source: AC, battery or unknown;
- workload: idle, CPU, GPU, memory, storage or mixed;
- thermal state: normal, elevated (temperature heuristic) or saturated
  (kernel throttle counter increased);
- lifecycle: running, startup or resume.

A deterministic context key separates detector baselines. Changing context does
not compare fundamentally different conditions, and a resume discards stale
baselines.

## Event fields

An `AnomalyEvent` records the metric, component/sensor, detection time, baseline
window (samples, start/end, mean interval), baseline value, observed value,
signed deviation, threshold multiple, method, severity, supporting sample count,
duration, limitations and recovery state. Severity is relative to configured
thresholds; it is not a hardware-damage claim.

## Configuration and verification

The Settings page exposes conservative, balanced and sensitive threshold
scales. Manual baseline reset is available in Investigation. `AnomalyConfig`
validates all untrusted values.

Deterministic coverage includes warm-up, steady signals, sustained and
single-sample spikes, hysteresis, cooldown, missing/invalid/stale data,
duplicate/out-of-order timestamps, zero MAD, outlier-resistant baselines,
counter resets, collection gaps, stale recovery, battery direction, irregular
intervals, bounded windows, deterministic identifiers, manual reset, quarantine,
tick expiry and configuration bounds.
