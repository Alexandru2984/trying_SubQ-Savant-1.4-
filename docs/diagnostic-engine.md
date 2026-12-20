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

The memory rule adds the derived used-memory percentage as supporting evidence
when available. The benchmark rule abstains with the exact incompatibility
(e.g. `different_threads`) instead of comparing unlike runs.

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
