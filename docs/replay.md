# Deterministic telemetry replay

`src/replay.rs` reconstructs a monitoring timeline from supplied telemetry. It
owns no sampler and performs no hardware access, so it cannot interfere with
live collection.

## Sources

Every replay identifies its source:

- a recording identifier;
- an evidence bundle;
- a named synthetic scenario.

Synthetic and replayed data are labelled in the Investigation workspace and CLI.
They are never presented as measurements from physical hardware.

## Playback

A `ReplaySession` merges one or more metric series onto a common timestamp axis.
`None` values remain explicit gaps. Playback supports:

- seek to a timestamp or fractional position;
- bounded speed from 0.1x to 16x;
- pause and resume;
- frame stepping;
- next/previous incident event navigation;
- automatic advancement from the UI ticker while playing.

Counts of timestamp discontinuities are retained rather than silently hidden.
Frames, metrics and speed are bounded.

## Analysis

`rerun_anomalies` feeds the replay through the same deterministic detector used
by live telemetry, using sample timestamps as `now` (never the wall clock).
`compare_detection` runs two detector configurations and reports common,
baseline-only and candidate-only event identifiers. Results are repeatable for
the same input.

## Synthetic scenarios

The regression fixtures cover:

- normal idle;
- a short CPU spike that must not become an incident;
- sustained CPU overload;
- thermal saturation;
- memory pressure;
- storage latency;
- battery discharge;
- sensor disappearance;
- sampling interruption;
- a counter reset;
- multiple simultaneous incidents.

Each scenario is named, synthetic and has expected anomaly metrics. The test
suite validates both expected detections and false-positive avoidance. Fixtures
are deterministic and require no hardware, root or GPU.

## CLI

```bash
hardwarescope replay --scenario sustained_cpu_overload
hardwarescope replay --scenario multiple_incidents --json
hardwarescope replay --scenario thermal_saturation --compare
```

`--compare` contrasts the default detector with a stricter minimum-duration
configuration. The command prints only deterministic fixture results.
