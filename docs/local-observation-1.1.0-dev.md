# Real local observation campaign – 1.1.0-dev

Executed on the development machine on 2026-12-21 with the release build
(`hardwarescope 1.1.0-dev`, Rust 1.100.0, Linux x86_64, AMD Ryzen 9 9955HX,
32 logical processors, 30 GiB RAM). Read-only user-authorized collection only.
No identifiers, serial numbers, hostnames or file contents are recorded.

## Available components (inventory)

| Component | Observed |
| --- | --- |
| CPU | 1 package, 16 physical cores, 32 logical processors |
| Memory | 30.0 GiB |
| GPUs | 2 |
| Block disks | 2 |
| Network interfaces | 7 |
| Sensor chips | 15 |
| PCI devices | 45 |
| USB devices | 11 |
| Storage controllers | 2 |
| DMI memory modules | permission restricted (explicit state, not zero) |
| Session / boot | Wayland, UEFI |

All 14 checked collector interfaces were available on this machine.

## Metric sources and availability

A three-sample live snapshot produced **207 metrics** from **88 distinct
documented sources** (`/proc/stat`, `/proc/meminfo`, `/proc/diskstats`,
`/proc/net/dev`, `/proc/pressure/memory`, hwmon `temp*/fan*/in*/power*/curr*`,
and so on).

| Availability | Count |
| --- | ---: |
| available | 174 |
| unsupported | 22 |
| temporarily unavailable | 11 |
| with a numeric value | 174 |

Units observed: %, Hz, °C, B/s, W, B, V, RPM, A and unitless counts. Nothing
missing was turned into zero.

## Configuration snapshot

`configuration capture` stored a snapshot with **181 components** and **71
observed relationships**:

| Relation | Count |
| --- | ---: |
| member of NUMA node | 48 |
| shared cache | 22 |
| power source | 1 |

All 71 edges were kernel-reported (`Observed`) with provenance and observation
time. 28 capability reports were included.

## Behavioral profile generation

`profile capture --count 12 --interval 250` saved **128 profiles** (the
documented per-run bound), skipped 87 further metrics by that bound (reported,
not silent), and had 0 failures:

| Lifecycle | Profiles |
| --- | ---: |
| initial (≥ 10 valid observations) | 96 |
| insufficient observations | 32 |

Context was classified as workload `unknown` and power `battery` from the
reported readings. Every saved profile had revision 1, low confidence, and
explicit missing-data accounting. The database grew to **520,192 bytes**.

## Diagnostic and historical workflow

- `diagnose`: **0 findings, 3 explicit abstentions**:
  - thermal: no comparable thermal profile pair;
  - storage latency: no comparable storage latency profile pair;
  - benchmark: no benchmark pair.
  With only one revision per key there is nothing to compare, so the engine
  abstains instead of inventing a finding.
- `trend --limit 20`: 20 keys, all `insufficient` with one revision and
  direction `unknown`.
- `timeline`: 101 entries (100 profile revisions + the boot event), 0 clock
  discontinuities, 0 duplicates, 0 uncertain alignment.
- `evaluate`: the synthetic dataset separately measured 12 scenarios, 6 TP,
  0 FP, 4 TN, 0 FN, 2 abstentions, precision 1.000, recall 1.000, mean detection
  latency 24,000 ms, max 120,000 ms.

The synthetic evaluation is **not** real-hardware diagnostic accuracy.

## Resource overhead

`/usr/bin/time -v` around the 12-sample profile capture:

```text
Elapsed (wall clock):        0:03.19
Maximum resident set size:  16,568 KiB
```

The wall time is dominated by the 12 samples × 250 ms sampling interval.

## Observed limitations

- DMI memory-module data is permission restricted in this environment; the
  application reports that state rather than a value.
- 22 metrics are unsupported and 11 temporarily unavailable by the platform.
- One revision per key is not enough for drift or trend analysis; a longer
  observation period is required.
- No suspend/resume, hotplug or thermal excursion occurred during the
  campaign, so those paths are covered only by deterministic tests.
