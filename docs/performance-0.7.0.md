# Performance measurements for 0.7.0

These are measurements from this development machine, not universal claims.
The commands are reproducible; the numbers will vary with hardware, compiler
and desktop session.

## Environment

- Linux, Wayland session, release build (`cargo build --release --locked`).
- Isolated profile: `/tmp/opencode/hardwarescope-soak-070`.
- Measurement tool: `/usr/bin/time -v`.
- Application soak mode: `HARDWARESCOPE_SOAK_SECONDS` navigates pages, keeps the
  compact window open and exits gracefully.

## Published 0.6.0 baseline

The 0.6.0 milestone documented a three-minute ordinary-monitoring soak on an
isolated profile:

| Measurement | 0.6.0 |
| --- | ---: |
| CPU average / peak | 1.07 % / 3 % |
| RSS first / steady | 197.8 / 198.7 MiB |
| Threads | 54 |
| Descriptors | 79 |
| Disk writes / database growth | 0 B |

That figure used a different measurement harness, so it is a reference, not a
strictly comparable benchmark.

## 0.7.0 three-minute soak

Command:

```bash
/usr/bin/time -v env \
  HARDWARESCOPE_PROFILE_DIR=/tmp/opencode/hardwarescope-soak-070 \
  HARDWARESCOPE_SOAK_SECONDS=180 \
  target/release/hardwarescope
```

Result:

| Measurement | 0.7.0 |
| --- | ---: |
| Wall time | 182.16 s |
| User + system CPU | 3.18 s |
| Computed CPU average | 1.75 % |
| Maximum RSS | 202.7 MiB (207,600 KiB) |
| Major page faults | 4 |
| Minor page faults | 24,280 |
| Voluntary / involuntary context switches | 9,219 / 2,461 |
| Swap | 0 |
| Exit status | 0 |

The harness reported `max_update_ms = 0.0088` and `max_overshoot_ms = 0.566`
for the soak loop, so navigation did not block the event loop measurably.

The CPU figure is computed from timed process CPU rather than the tool's rounded
"1 %" display. It includes startup and inventory collection. The RSS is about
4 MiB above the published 0.6.0 steady value; because the harness and run length
differ, this is neither an optimization nor a regression claim. Threads and
descriptors were not sampled in this run.

## Replay microbenchmark

```bash
/usr/bin/time -f 'elapsed=%e s max_rss=%M KiB' \
  target/release/hardwarescope replay --scenario multiple_incidents --compare
```

Result: less than 0.01 s elapsed, 9,908 KiB maximum RSS, two deterministic
synthetic anomalies, and no detector-configuration differences for that
scenario. There is no 0.6.0 replay feature to compare against.

## Storage efficiency

Schema v7 is additive and leaves raw recordings unchanged. The 60 s aggregate
resolution is maintained by triggers during recording; explicit rebuilds stream
samples transactionally for any supported resolution and store one row per
metric/resolution bucket with min/max/mean, bounded p95, valid and missing
counts. Tests verify peak/gap preservation, retry idempotence and cascade
behavior. A long-duration database-size comparison was not run in this session,
so no aggregate compression ratio is claimed.
