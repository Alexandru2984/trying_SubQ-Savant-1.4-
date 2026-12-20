# Performance and feature-matrix acceptance – 0.10.0

Measured on this development machine (Linux x86_64, AMD Ryzen 9 9955HX,
32 logical processors, 30 GiB RAM). These are reproducible local measurements,
not multi-machine results.

## Collector storage and query latency

`cargo test --locked --release --test fleet_scale -- --nocapture`

Workload: 20 batches per simulated host, 50 samples per batch, temporary
`fleet.db`.

| Simulated hosts | Samples | Ingestion (ms) | Summary + query (ms) | Database bytes |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1,000 | 2 | 0 | 2,471,816 |
| 10 | 10,000 | 28 | 0 | 7,180,392 |
| 50 | 50,000 | 131 | 2 | 19,951,864 |
| 100 | 100,000 | 277 | 4 | 36,335,960 |

Compared with the 0.9.0 measurement (100 hosts: 274 ms, 36.3 MB), the result is
within run-to-run noise. No regression is demonstrated, and no improvement is
claimed.

## Agent collection cost

`cargo test --locked --release --test agent_scale -- --nocapture`

```
cycles=20 samples_total=1380 samples_per_cycle=69
elapsed_ms=830 per_cycle_ms=41.50
rss_before_bytes=4354048 rss_after_bytes=4366336 rss_delta_bytes=12288
```

This is inside the 0.9.0 observed range (14–59 ms per cycle, +8–16 KiB RSS).
The test asserts only generous bounds (< 10 s per cycle, < 512 MiB RSS growth)
so it is a regression guard, not a precise benchmark.

## Feature matrix

| Configuration | Command | Result |
| --- | --- | --- |
| Desktop, all targets | `cargo check --locked --all-targets` | Passed |
| Headless agent + collector | `cargo check --locked --no-default-features --lib --bins` | Passed; no GPUI, tray, zbus or wgpu in `cargo tree` |
| Optional GPU compute | `cargo check --locked --features gpu-compute --all-targets` | Passed |
| Documentation | `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --locked` | Passed |
| Full suite | `cargo test --locked` | 800 passed |

## GPUI state-load responsiveness (release)

These measure the state/model queries that the GPUI pages run off-thread, not
rendered frame time:

```
fleet_state hosts=100 reload_ms=2 select_and_investigation_ms=4
firmware_state platforms=50 observations=10 revisions=10 load_ms=0
```

Commands:

```bash
cargo test --locked --release --bin hardwarescope fleet_reload_state_cost -- --nocapture
cargo test --locked --release --bin hardwarescope firmware_load_state_cost -- --nocapture
```

The values are sub-10 ms on this machine for 100 hosts and 50 firmware
platforms. No frame-time claim is made; actual rendering latency on a display
was not measured.

## Not measured

* GPUI frame time or interaction latency on a physical display.
* Network bytes or latency between separate machines.
* Long-running database growth under retention.
* Multi-machine HA failover timing (blocked on an authorized environment).

These are documented gaps, not claimed results.
