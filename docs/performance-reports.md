# Benchmark telemetry and comparative reports

## Environment capture

When a benchmark starts, the application captures the current environment into
`BenchmarkEnvironment`: kernel, OS, CPU governor and frequency driver, logical
processors, total memory, power source, AC/battery state, load average, maximum
CPU/GPU temperature, GPU adapter and driver. Fields the platform does not expose
stay `None`.

## Telemetry link

A benchmark run records full-run start/end timestamps and, when telemetry
correlation is enabled, a `BenchmarkTelemetryLink`:

```text
session_id, start_ms, end_ms, warmup_end_ms (optional)
```

The recording contains `marker.benchmark.start` and a terminal
`completed`/`cancelled`/`failed` marker. The link is persisted in
`benchmark_telemetry` and remains available after restart. A benchmark result can
be opened directly in the Investigation workspace.

## Comparative report

`src/perf.rs` reuses the benchmark suite's compatibility rules. It reports:

- workload and both sides' application version, timestamp and throughput;
- relative throughput and percentage change only for compatible runs;
- explicit incompatibility rather than a comparison across different threads,
  units, workload versions, parameters or adapter classes;
- environment differences (kernel, OS, governor, driver, power source, battery,
  GPU, CPU count, memory);
- single-trial and environment-change limitations;
- optional exact telemetry-window statistics.

The report renders as text, CSV, self-contained HTML and JSON. The benchmark
comparison panel exposes CSV, JSON, HTML and TEXT exports.

## Telemetry summaries

`TelemetryWindowSummary` uses `analytics::range_statistics` over retained series
points. It preserves gaps as missing samples and reports exact nearest-rank p95.
`compare_windows` produces separate before/during/after statistics for an event
window.

No causal attribution is made: a temperature or frequency change coinciding with
a benchmark is evidence for investigation, not proof of throttling.

The Investigation workspace renders the comparison when a benchmark result with
a telemetry link is opened. It shows exact before/during/after counts, missing
samples, min/mean/max/p95 and three synchronized charts (one per window) for the
selected metric. The comparison uses a 60 s context on each side of the
measurement window and never fills missing readings.
