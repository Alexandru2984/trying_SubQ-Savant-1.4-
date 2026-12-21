# Evidence-driven diagnostic engine

HardwareScope 1.1.0 development adds an explainable rule layer
(`src/diagnosis.rs`) above behavioral profiles. It is separate from the live
snapshot checks in `src/diagnostics.rs`: this engine evaluates *windows* and
returns evidence-bearing findings, while the existing engine keeps its current
role.

## Output model

Every finding contains:

- stable rule id and rule version,
- component and observation interval,
- category and severity,
- **supporting**, **contradicting** and **missing** evidence items (reference,
  source, rendered observation, availability, note),
- a **candidate explanation** with alternatives and `confirmed: false`,
- a qualitative confidence level with explicit reasons,
- limitations and suggested additional observations.

When a prerequisite is absent the rule **abstains** with the missing evidence
and a rationale. It never emits a finding from insufficient data.

## Rules (engine v1)

| Rule | Prerequisites | Finding condition | Candidate explanation |
| --- | --- | --- | --- |
| `thermal.sustained_deviation.v1` | Baseline/current profile pair for a temperature metric, ≥ 10 valid observations each, baseline confidence not insufficient | Median rise ≥ max(3 × baseline robust scale, 5 °C) | Sustained thermal deviation; alternatives include ambient temperature, workload intensity, cooling/airflow and sensor placement |
| `storage.latency_increase.v1` | Baseline/current pair for a storage latency metric in ms, ≥ 10 valid observations each | Current median ≥ 1.5 × baseline, or ≥ 3 robust sigma | Increased storage response latency; alternatives include I/O congestion, filesystem activity, device health and access pattern |
| `memory.sustained_pressure.v1` | Kernel `memory some avg10` | Pressure ≥ 10 % | Sustained memory pressure; alternatives include a memory-intensive workload and cache reclaim |
| `benchmark.throughput_regression.v1` | A benchmark pair that `compare_runs` accepts as compatible | Throughput ≤ −10 % | Benchmark throughput below the compatible baseline; alternatives include background load, thermal/power state, power source and run variability |
| `cpu.frequency_reduction.v1` | Frequency profile pair (Hz), ≥ 10 valid each, CPU utilization available | Utilization ≥ 20 % and median frequency ≤ 90 % of baseline | Observed frequency below the comparable baseline; alternatives include thermal throttling, power/thermal limits, governor policy, idle/C-states and reported-vs-effective frequency |
| `gpu.utilization_shift.v1` | GPU utilization profile pair, ≥ 10 valid each | ≥ 15 percentage-point shift or ≥ 3 robust sigma | GPU utilization shifted; alternatives include workload, power state, driver and thermal state. Always `Info`, never a defect |
| `power.consumption_increase.v1` | Power profile pair (W), ≥ 10 valid each | ≥ 1.25× baseline and ≥ 3 robust sigma | Observed power draw increased under the same context; alternatives include workload, GPU/storage activity, charging, ambient temperature and measurement source |

The memory rule adds the derived used-memory percentage as supporting evidence
when available. The benchmark rule abstains with the exact incompatibility
(e.g. `different_threads`) instead of comparing unlike runs. The frequency rule
requires utilization so an idle frequency drop is not mistaken for throttling,
and records missing throttle-counter/temperature evidence explicitly.

## Confidence

Confidence is qualitative (`Insufficient`, `Low`, `Medium`, `High`) and is
capped for statistical findings: profile-derived findings never exceed
`Medium` and list `statistical_only`. Benchmark findings list
`single_pair`/`environment_not_controlled`. No probability of failure is
produced.

## Privacy and safety

- Metric identifiers, component ids and benchmark labels only; no command
  lines, user names, file contents or network identifiers.
- Read-only: no rule changes voltage, frequency, fan, power or thermal limits.
- A statistical deviation is never labelled a hardware failure.

## Exchange metadata extension

`exchange::observe::attach_diagnostic_context` adds a bounded
`diagnosticContext` payload object and advertises the optional capability
`hardwarescope.diagnostics.metadata.v1`. This uses the contract's existing
optional-extension behavior (additional properties are permitted and preserved;
optional capabilities are not required). It carries rule id/version, component,
interval, category, severity, qualitative confidence, candidate summary, evidence
counts and up to four limitations for at most 16 findings, plus at most 16
abstentions. No raw telemetry, command line or host identifier is included, and
a document without the extension validates exactly as before.

## CLI

```bash
hardwarescope diagnose [--database PATH] [--json]
```

It loads the latest two stored revisions per profile key (if a database
exists), takes a live read-only snapshot for pressure evidence, evaluates the
rules and prints findings and abstentions. Missing profiles produce explicit
abstentions, not fabricated findings.

## Known limitations

- Rules are evaluated per metric-family pair; cross-metric lag analysis is not
  implemented yet.
- Ambient temperature and controlled workloads are unavailable, which caps
  confidence.
- Configuration-change association and longitudinal trends belong to later
  phases.
