# Diagnostic scenario evaluation

HardwareScope 1.1.0 development includes a versioned, repository-owned
synthetic evaluation dataset (`src/evaluation.rs`, dataset v1, engine v1).
`hardwarescope evaluate [--json]` renders it.

**These are synthetic results.** They demonstrate rule behavior and
determinism; they are not evidence of real-hardware diagnostic accuracy.

## Dataset

Fifteen deterministic scenarios, each labelled for one rule:

| Scenario | Expected |
| --- | --- |
| `stable_idle` | No thermal finding |
| `normal_workload_transition` | No thermal finding |
| `brief_harmless_spike` | No thermal finding |
| `sustained_thermal_deviation` | Thermal finding |
| `gradual_longitudinal_drift` | Thermal finding |
| `contradictory_low_coverage` | Thermal finding with contradicting evidence |
| `insufficient_evidence` | Thermal abstention |
| `persistent_storage_congestion` | Storage finding |
| `sustained_memory_pressure` | Memory finding |
| `memory_pressure_below_threshold` | No memory finding |
| `benchmark_throughput_regression` | Benchmark finding |
| `benchmark_incompatible_runs` | Benchmark abstention |
| `cpu_frequency_reduction_under_load` | Frequency finding (utilization ≥ 20 %) |
| `gpu_utilization_shift` | GPU utilization finding |
| `power_consumption_increase` | Power finding |

Profiles use advancing 60-second windows with 60 observations each, so
detection latency is meaningful. No random input is used. Negative scenarios
and abstention are part of the dataset, not an afterthought.

## Replay and latency

Profile scenarios are replayed **incrementally**: the engine is evaluated on
each prefix of the revision chain. Detection latency is the time between the
labelled onset and the period end of the first prefix that detects the finding.
This is event-level evaluation, separate from individual-sample evaluation.

## Metrics

| Metric | Definition |
| --- | --- |
| True positive | Expected finding was produced |
| False positive | A finding appeared where `NoFinding` was expected, or instead of an expected abstention |
| True negative | No finding where `NoFinding` was expected |
| False negative | Expected finding was missed, or an expected abstention produced neither abstention nor finding |
| Abstention | Expected abstention was produced |
| Precision | TP / (TP + FP); 1.0 when nothing positive was predicted |
| Recall | TP / (TP + FN) |

## Measured result (dataset v1)

```text
scenarios=15 tp=9 fp=0 tn=4 fn=0 abstentions=2 precision=1.000 recall=1.000 mean_latency_ms=15000 max_latency_ms=120000
```

The gradual-drift scenario has a 120-second latency because each single step
stays below the threshold; it is detected only once the accumulated deviation
crosses it. That also demonstrated and motivated the engine fix to compare
against the oldest established baseline instead of only the adjacent revision.

## Known limitations

- The dataset is small and synthetic; it cannot estimate real-world accuracy.
- Rules and scenarios are developed together, so the result is a behavior
  contract, not an independent blind benchmark.
- Only engine v1 rules and the four implemented categories are covered.
- No physical hardware acceptance is claimed.
