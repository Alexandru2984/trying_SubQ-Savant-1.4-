# Real local observation campaign – 1.2.0-dev

Executed 2026-12-21 with the release build `hardwarescope 1.2.0-dev` (code
commit `5380dd9`) on the development machine: Linux x86_64, AMD Ryzen 9 9955HX,
32 logical processors, 30 GiB RAM, Wayland session, battery present. Read-only,
ordinary-user collection only; no sudo, no raw devices, no hardware control.
No hostnames, serial numbers or file contents are recorded.

## Available components and metric sources

A two-sample live snapshot produced **207 metrics from 88 distinct documented
sources**.

| Availability | Count |
| --- | ---: |
| available | 174 |
| unsupported | 22 |
| temporarily unavailable | 11 |

Units observed included %, Hz, °C, B, B/s, W, V, A, RPM and unitless counts.
Every missing value stayed an availability state, never zero.

## Energy domains and profile construction

`profile capture --count 12 --interval 250` on a disposable database:

| Field | Observed |
| --- | --- |
| Profiles saved | 128 (the documented per-run bound) |
| Skipped by that bound | 87 (reported, not silent) |
| Failed | 0 |
| Lifecycle | 96 `initial`, 32 `insufficient_observations` |
| Context | workload `idle`, power `battery` |
| Database | ~520 KiB |

Every saved profile had revision 1, explicit coverage/missing accounting and a
confidence level. One revision per key is not enough for drift or trend
analysis.

## Diagnostic workflow

`diagnose` produced **0 findings and 6 explicit abstentions** (one per rule:
thermal, storage latency, memory pressure, benchmark, frequency, GPU
utilization, power). The reason is structural: a single revision per profile key
gives no baseline/current pair, so the engine abstains instead of inventing a
finding. Memory pressure was available in this snapshot and did not exceed the
finding threshold.

## Timeline

`timeline` produced **101 entries**: 100 profile revisions (`derived`) and the
boot event (`observed`). Zero clock discontinuities, zero duplicate events and
zero uncertain alignments. No configuration snapshot pair existed in this
disposable database, so no configuration markers were attached.

## Resource overhead

`/usr/bin/time -v` around the 12-sample capture:

```text
Elapsed (wall clock):       0:04.17
Maximum resident set size:  16,784 KiB
```

Wall time is dominated by 12 samples × 250 ms.

## What this campaign does not establish

- It is an observational sample on one machine, not a controlled workload.
- It has no ground truth, so it does not measure diagnostic accuracy, false
  positives or error. Those are measured separately by the synthetic dataset
  (12/12 numerical cases) and the labelled diagnostic scenarios
  (precision 1.000, recall 1.000), which are **not** physical validation.
- No suspend/resume, hotplug or thermal excursion occurred during the campaign.
- External power-meter verification and physical battery calibration remain
  owner/external gates.
