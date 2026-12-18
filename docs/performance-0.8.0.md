# Performance measurements for 0.8.0

These are measurements from this development machine, not universal claims.
Commands are reproducible; numbers vary with hardware, compiler and desktop
session.

## Environment

- Linux, Wayland, release build (`cargo build --release --locked`).
- Isolated profile under `/tmp/opencode/hardwarescope-soak-080*`.
- `/usr/bin/time -v`.
- Soak mode navigates every page, keeps the compact window open and exits
  gracefully after 180 s.

## 0.7.0 baseline

The prior milestone measured 180 s on the same harness:

| Measurement | 0.7.0 |
| --- | ---: |
| User + system CPU | 3.18 s |
| Wall time | 182.16 s |
| Computed CPU average | 1.75 % |
| Maximum RSS | 202.7 MiB |

## First 0.8.0 measurement

The first 0.8.0 run, before throttling topology rebuilds and capping rendered
tree rows:

| Measurement | 0.8.0 initial |
| --- | ---: |
| User + system CPU | 5.74 s |
| Wall time | 183.62 s |
| Computed CPU average | 3.13 % |
| Maximum RSS | 211.2 MiB |

The added cost was dominated by rebuilding the complete topology graph on every
telemetry sample and rendering every matching topology row while the soak
visited that page.

## Bounded changes

- Topology is rebuilt at most every 30 s, or immediately after inventory change.
- The topology tree renders at most 400 matching rows and states that it is
  truncated; filters/search reach the rest.
- Health profiles are computed on explicit refresh, not every sample.
- Replay frames, correlation inputs, health evidence and incident stores remain
  bounded.

## Final 0.8.0 measurement

Same 180 s command and isolated-profile harness:

| Measurement | 0.8.0 final |
| --- | ---: |
| User + system CPU | 3.30 s |
| Wall time | 182.28 s |
| Computed CPU average | 1.81 % |
| Maximum RSS | 202.0 MiB (206,852 KiB) |
| Major / minor page faults | 103 / 23,808 |
| Voluntary / involuntary context switches | 9,376 / 952 |
| Swap | 0 |
| Exit status | 0 |

The soak loop reported `max_update_ms = 0.0074` and
`max_overshoot_ms = 0.535`.

Against 0.7.0, this is effectively unchanged within harness noise: +0.06
percentage points CPU and -0.7 MiB RSS. No improvement is claimed. The measured
change from the initial 0.8.0 run is reported because both runs used the same
harness, but a single pair of runs is not a statistical benchmark.

## Replay microbenchmark

```bash
/usr/bin/time -f 'elapsed=%e s max_rss=%M KiB' \
  target/release/hardwarescope replay --scenario multiple_incidents --compare
```

Result: under 0.01 s elapsed, 10,016 KiB maximum RSS, two deterministic
synthetic anomalies and no detector-configuration differences for that
scenario.
