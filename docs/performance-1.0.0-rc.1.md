# Performance and endurance measurements – 1.0.0-rc.1

Measured on this development machine: Linux x86_64, AMD Ryzen 9 9955HX (32
logical processors), 30 GiB RAM, kernel `7.0.0-48-generic`, rustc 1.100.0.
These are reproducible local measurements, not multi-machine results. No
private host identifiers are recorded.

The fleet dashboard summary was optimized in this milestone after being
measured; every other measured path is unchanged and its numbers are expected
to agree with 0.10.0. They are reported as observed, not as an improvement.

## Collector storage and query latency

`cargo test --locked --release --test fleet_scale -- --nocapture`

Workload: 20 batches per simulated host, 50 samples per batch, temporary
`fleet.db`.

| Simulated hosts | Samples | Ingestion (ms) | Summary + query (ms) | Database bytes |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1,000 | 2 | 0 | 2,492,416 |
| 10 | 10,000 | 27 | 0 | 7,180,392 |
| 50 | 50,000 | 134 | 2 | 19,951,864 |
| 100 | 100,000 | 276 | 4 | 36,335,960 |

0.10.0 recorded 277 ms and 36,335,960 bytes at 100 hosts. The difference is
run-to-run noise; no regression or improvement is claimed.

## Agent collection cost

`cargo test --locked --release --test agent_scale -- --nocapture`

```text
cycles=20 samples_total=1420 samples_per_cycle=71 elapsed_ms=420 per_cycle_ms=21.00
rss_before_bytes=4489216 rss_after_bytes=4505600 rss_delta_bytes=16384
```

Within the previously observed range (14–59 ms per cycle, +8–16 KiB RSS). The
test asserts only generous bounds, so it is a regression guard, not a precise
benchmark.

## Fleet dashboard summary (optimized in this milestone)

`cargo test --locked --release --test fleet_summary_scale -- --nocapture`

Workload: 100 simulated hosts, 10 batches × 50 samples each, database populated
outside the timed region, 10 measured `host_summaries` runs after a warm-up.

| Revision | Per run | Total (10 runs) |
| --- | ---: | ---: |
| Before (per-host count queries + host re-fetch) | 2.90 ms | 29 ms |
| After (grouped count queries, loaded host row) | 1.51 ms | 15 ms |

The change removes four queries per host plus a per-host host lookup, so the
cost grows with hosts rather than hosts × tables. Correctness is guarded by a
two-host attribution test and the existing isolation tests. No other hot path
was changed.

## Startup cost

`cargo test --locked --release --test startup_scale -- --nocapture`

Measured work before the first frame: settings load, local history database
open/migration, collector database open/migration and static hardware inventory.

```text
startup settings_ms=0.03 cold_history_ms=1.35 warm_history_ms=0.23
cold_fleet_ms=1.15 warm_fleet_ms=0.15 inventory_ms=801.92 total_ms=804.84
cpus=32 gpus=2 disks=46 sensors=15
```

Database initialization is a few milliseconds; static hardware discovery
dominates. It runs once at startup (with the existing slow-diagnostics cache and
periodic refresh worker), so it is recorded as the demonstrated startup cost
rather than optimized speculatively.

## GPUI state-load responsiveness (release)

State/model queries run off the UI thread by the workspaces, not rendered frame
time:

```text
fleet_state hosts=100 reload_ms=0 select_and_investigation_ms=4
firmware_state platforms=50 observations=10 revisions=10 load_ms=0
```

Commands:

```bash
cargo test --locked --release --bin hardwarescope fleet_reload_state_cost -- --nocapture
cargo test --locked --release --bin hardwarescope firmware_load_state_cost -- --nocapture
```

Sub-10 ms on this machine. No frame-time claim is made.

## Bounded endurance profile

`cargo test --locked --release --test endurance -- --ignored --nocapture`

Actually executed: 1,000 paced cycles (10 ms pacing), 25 samples per cycle,
with a range query every 50 cycles.

```text
cycles=1000 samples=25000 elapsed_s=10.4 rss_delta_bytes=2457600 db_bytes=2183168
```

This is a 10.4-second bounded profile, not a multi-day soak. It shows no
unbounded memory growth in the recording/query path and a deterministic
database size for the fixed workload.

## Not measured

- GPUI frame time or interaction latency on a physical display.
- Network bytes or latency between separate machines.
- Multi-day database growth under retention.
- Multi-machine HA failover timing (needs an authorized environment).

These are documented gaps, not claimed results.
