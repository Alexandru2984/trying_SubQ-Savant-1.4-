# Performance and endurance – 1.2.0-dev

Measured on 2026-12-26 on this development machine: Linux x86_64, AMD Ryzen 9
9955HX (32 logical processors), 30 GiB RAM, kernel `7.0.0-48-generic`, release
profile, commit `a47ee9a`. Local measurements only; no multi-machine claim and
no host identifiers.

The machine was in its quiet mode: platform profile `quiet`, governor
`powersave`, energy preference `power`. The state during earlier reports was not
recorded, so their numbers are not directly comparable. The comparison with the
version before the audit below was made in the same state.

## Before and after the audit

Both versions were built with `--release --no-default-features` and run
alternately, five times each. Medians, with the range in brackets:

| Measurement | Before (`22dc6a1`) | After (`a47ee9a`) |
| --- | ---: | ---: |
| Fleet summary, 100 hosts | 2.92 ms (2.88–2.95) | 2.94 ms (2.92–2.96) |
| Agent collection cycle | 27.65 ms (20.95–32.40) | 28.75 ms (27.05–30.15) |

The differences are smaller than the variation between runs.

## Startup cost

`cargo test --locked --release --test startup_scale -- --nocapture`, three runs:

| Step | Range |
| --- | ---: |
| Settings | 0.07–0.12 ms |
| History database, new / existing | 2.31–2.69 / 0.40–0.46 ms |
| Fleet database, new / existing | 2.86–3.25 / 0.28–0.31 ms |
| Static inventory | 383–936 ms |

The first inventory was the slowest. It depends on the driver and GPU state and
is not a stable benchmark.

## Agent and collector

One agent with the example configuration and one collector, connected with TLS on
the loopback. CPU time over 50 seconds after an 8-second warm-up, one run:

| Process | CPU (of one core) | Resident memory, start → end |
| --- | ---: | ---: |
| Agent, 1-second interval | 1.08 % | 6.7 → 7.0 MiB |
| Collector | 0.56 % | 10.9 → 12.6 MiB |

Neither log contained an error. One minute does not show whether memory grows
over days.

## Fleet storage

`cargo test --locked --release --test fleet_scale -- --nocapture`:

| Hosts | Samples | Ingest | Summary and query | Database |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1,000 | 5 ms | 0 ms | 2.4 MiB |
| 10 | 10,000 | 56 ms | 1 ms | 6.8 MiB |
| 50 | 50,000 | 284 ms | 3 ms | 19.0 MiB |
| 100 | 100,000 | 578 ms | 6 ms | 34.7 MiB |

## Endurance

Both profiles are paced and bounded. They are not a multi-day soak.

```text
endurance:              cycles=1000 samples=25000 elapsed_s=10.5
                        rss_delta_bytes=2363392 db_bytes=2236416
intelligence_endurance: cycles=2000 retained_revisions=6 elapsed_s=12.28
                        rss_delta_bytes=1581056 db_bytes=1449984
```

## Not measured

- Frame time and CPU use of the desktop application on a physical display.
- Network cost between separate machines.
- Memory and database growth over several days.
