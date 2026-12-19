# Performance measurements – 0.9.0

These measurements come from `tests/fleet_scale.rs`, run locally with:

```bash
cargo test --locked --release --test fleet_scale -- --nocapture
```

They are a **simulation on one machine** (one collector process, one SQLite
database, synthetic agents), not results from independently running physical
servers. Host counts are simulated host identities. Numbers will vary with
CPU, filesystem and storage.

## Collector storage and query latency

Workload: 20 batches per host, 50 metric samples per batch (1,000 samples per
host), `fleet.db` on a temporary local filesystem.

| Simulated hosts | Batches | Samples | Ingestion (ms) | Summary + query (ms) | Database bytes |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 20 | 1,000 | 2 | 0 | 2,455,336 |
| 10 | 200 | 10,000 | 31 | 0 | 7,164,008 |
| 50 | 1,000 | 50,000 | 134 | 2 | 19,935,480 |
| 100 | 2,000 | 100,000 | 274 | 4 | 36,319,576 |

The query column covers `host_summaries` for the whole fleet plus a
100,000-row-limited sample query for one host. Ingestion grows roughly
linearly in this range. The test asserts only generous bounds (ingestion under
120 s, query under 5 s) so it is a regression guard rather than a flaky
performance gate.

## Agent collection cost

`tests/agent_scale.rs` runs 20 bounded real collection cycles with the default
collector selection on this machine:

| Measurement | Observed |
| --- | --- |
| Samples per cycle | 65 |
| Wall time per cycle | 14–59 ms across runs (system load dependent) |
| RSS before/after 20 cycles | +8–16 KiB |

These are single-machine observations, not a claim about other hardware. The
test asserts only that a cycle stays under 10 s and RSS growth under 512 MiB.
The agent also counts transmitted bytes (`AgentMetrics::bytes_sent`), asserted
in the multi-host integration test; per-sample network overhead has not been
benchmarked precisely.

## Not yet measured

* Real network round-trip overhead between separate machines.
* Desktop fleet rendering with a large host list.
* Long-running database growth under retention.

These are documented gaps, not claimed results. The bounded spool, retention
and query limits are enforced by configuration and tests rather than inferred
from the table above.
