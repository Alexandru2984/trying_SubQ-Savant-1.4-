# Performance and endurance – 1.1.0-dev

Measured on this development machine: Linux x86_64, AMD Ryzen 9 9955HX (32
logical processors), 30 GiB RAM, kernel `7.0.0-48-generic`, rustc 1.100.0.
Local measurements only; no multi-machine claim and no host identifiers.

## Startup cost

`cargo test --locked --release --test startup_scale -- --nocapture`

```text
startup settings_ms=0.04 cold_history_ms=1.41 warm_history_ms=0.28
cold_fleet_ms=1.33 warm_fleet_ms=0.15 inventory_ms=47.54 total_ms=50.75
cpus=32 gpus=2 disks=46 sensors=15
```

An earlier run of the same test on this machine measured `inventory_ms=801.92`.
Static hardware discovery is therefore highly variable (driver/GPU state, page
cache), while database open/migration stays at a few milliseconds. The
inventory number is reported as observed, not as a stable benchmark.

## GPUI state-load responsiveness (release)

```text
fleet_state hosts=100 reload_ms=0 select_and_investigation_ms=4
firmware_state platforms=50 observations=10 revisions=10 load_ms=0
```

Sub-10 ms for the measured state queries. No rendered frame-time claim is made.

## Fleet dashboard summary (optimized)

`cargo test --locked --release --test fleet_summary_scale -- --nocapture`

| Revision | Per run (100 hosts) |
| --- | ---: |
| Before (per-host count queries + host re-fetch) | 2.90 ms |
| After (grouped count queries, loaded host row) | 1.51 ms |

## Diagnostic evaluation (synthetic)

`hardwarescope evaluate` on dataset v1: 12 scenarios, 6 TP, 0 FP, 4 TN, 0 FN,
2 abstentions, precision 1.000, recall 1.000, mean detection latency 24,000 ms,
max 120,000 ms. These are synthetic scenario results, not real-hardware
accuracy.

## Intelligence-layer endurance

`cargo test --locked --release --test intelligence_endurance -- --ignored --nocapture`

Actually executed: 2,000 paced cycles (5 ms pacing). Each cycle builds a
profile from 60 observations, persists it, runs the diagnostic engine, derives a
trend and assembles a timeline with one synthetic event.

```text
cycles=2000 retained_revisions=6 profile_keys=1 findings_seen=1801
elapsed_s=10.33 per_cycle_us=5166 rss_delta_bytes=2064384 db_bytes=2596864
```

This is a 10.3-second bounded profile, not a multi-day soak. It shows bounded
resident memory and deterministic database growth for a fixed workload. The
per-cycle time is dominated by the intentional pacing, not computation.

## Resource ownership

- Sampling worker and recording writer are joined on shutdown (existing tests).
- Profile, trend, timeline and diagnosis operations are synchronous and
  bounded; the GPUI workspaces run their queries on worker threads with
  cancellation and generation checks.
- SQLite connections are owned per worker/test and closed with their scope.
- Temporary benchmark/storage files are removed by their owning guard.

## Not measured

- Rendered GPUI frame time or interaction latency on a physical display.
- Network cost between separate machines.
- Multi-day database growth under retention.
- Multi-machine HA failover timing (needs an authorized environment).
