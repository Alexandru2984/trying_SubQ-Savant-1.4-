# Architecture

HardwareScope is one Cargo package with a `hardwarescope` library and a `hardwarescope`
binary. The library contains everything that can be tested without a display server; the
binary contains the GPUI workspace and the CLI dispatch.

## Layers

| Layer | Modules | Responsibility |
| --- | --- | --- |
| Platform access | `platform/linux/*` | Read-only kernel interfaces; parsing and unit normalization |
| Domain model | `model/*` | Availability states, units, metrics, snapshots, inventory |
| Collection orchestration | `inventory.rs` | Static inventory assembly and stateful `Sampler` |
| Concurrency | `sampling.rs` | One worker thread, commands, bounded snapshot queue |
| Retention & analysis | `history.rs`, `metrics.rs`, `analytics.rs`, `alerts.rs` | Ring buffers, statistics, downsampling, flattening, thresholds |
| Investigation | `anomaly.rs`, `baseline.rs`, `incident.rs`, `investigation.rs`, `evidence.rs`, `replay.rs`, `assistant.rs` | Robust anomaly detection, operating contexts, unified evidence timeline, correlation/diagnosis, portable bundles, deterministic replay and grounded-assistant validation |
| Hardware analysis | `topology.rs`, `health.rs`, `perf.rs` | Unified topology/capability graph, evidence-based longitudinal health profiles and comparative benchmark/telemetry reports |
| Persistence | `storage.rs` | Versioned SQLite schema (v14), batched recordings, incidents/evidence, health profiles, benchmark telemetry links, firmware intelligence, campaigns, hypotheses, configuration snapshots, behavioral profile revisions, energy observations and continuously maintained plus explicitly rebuilt multi-resolution aggregates |
| Output | `report.rs`, `benchmark.rs`, `cli.rs` | Sanitized reports, bounded workloads, headless commands including replay/evidence inspection |
| Presentation | `app.rs`, `ui/*`, `ui_state.rs` | GPUI state and rendering; `ui/cpu_views.rs` and `ui/device_tree.rs` keep independent views out of the main page module; pure interface state |

Dependencies point downward: collectors never import UI code, and the UI never reads `/proc`
or `/sys` directly.

## Data flow

1. `collect_inventory()` runs once at startup (or on explicit refresh) and produces static
   `Inventory` data.
2. `SamplingEngine::start()` spawns one named worker thread that owns a `Sampler`.
3. Every interval the worker gathers a `Snapshot`, each collector isolated from the others.
4. Snapshots go into a single latest-slot: a newer snapshot replaces an unconsumed older one,
   and replacements are counted. The dashboard therefore always has the newest coherent data,
   and memory cannot grow with consumer lag.
   Recording does not depend on the UI: the sampling worker forwards flattened samples to a
   bounded recording queue drained by a dedicated writer thread.
5. The GPUI ticker (foreground, 400 ms) drains the channel, keeps the latest snapshot, updates
   bounded histories, sensor statistics, alert evaluation, anomaly baselines and the incident
   store, and advances any active replay, then requests a redraw.
6. Anomalies, diagnostics, correlations, alerts, power/thermal context changes, hotplug and
   collector failures become evidence-bearing incident events; repeated conditions merge
   instead of flooding the timeline.
7. Inventory and snapshot data feed a bounded topology/capability graph and evidence-based
   health profiles. Health profiles are persisted with explicit provenance and limitations.
8. Investigation queries historical series from SQLite read-only, runs bounded correlation and
   diagnosis, and can export/import a portable evidence bundle or replay a labelled series.
9. Benchmark completion captures environment metadata, links to its recorded telemetry window,
   persists the result and exposes a compatible-run comparative report.
10. Rendering reads only in-memory state.

## Concurrency and lifecycle

- Collector cadences are independent: fast telemetry every tick; GPU and processes every
  second tick; idle-state, throttle and powercap diagnostics every fifth tick. Cached values
  carry a timestamp and a freshness flag and are never recorded as new observations.
- Commands (`Pause`, `Resume`, `SetGpuPolicy`, `SetConfig`, recording controls, `Shutdown`)
  travel on a separate channel.
- `SamplingEngine::drop` sends `Shutdown` and joins the worker, so no collector outlives the
  application.
- A `flock`-based profile lock makes exactly one process the owner of startup recovery and
  recording. Other instances open the database read-only. Opening a database never changes a
  recording's lifecycle.
- Recording sessions are flushed and closed on shutdown; the next owner recovers crash-left
  sessions as `interrupted`.
- Exports are streamed in bounded batches and published through a no-clobber hard link, so a
  partial or cancelled export is never visible under a final name.
- Benchmarks run on a dedicated thread with `AtomicBool` cancellation and `AtomicU8` progress.
  Results return through a channel polled by the UI ticker.
- Exports run on a short-lived thread so a large session cannot freeze rendering.

## Identity and stability

- Device identity uses stable names or PCI addresses, never enumeration order alone.
- Sensor identity is `chip:category:label`, with an occurrence suffix for genuinely identical
  chips; hwmon directory numbers are never used as identity.
- GPU history keys are PCI addresses, so adapter reordering does not mix series.

## Bounded resources

| Resource | Bound |
| --- | --- |
| Snapshot slot | One snapshot; an unconsumed older one is replaced and counted |
| Recording queue | 8 batches plus the writer's current batch |
| Metric histories | 512 tracked metrics, 60-86,400 points each |
| Alert history | 200 events |
| Process rows rendered | Virtualized list over at most 1000 rows |
| Sensor rows | Hardware-bound, capped at 400 rendered rows |
| Recording buffer | Flushed in batches of 120 samples |
| Benchmark duration | At most 120 s in the UI, hard-capped by `BenchmarkLimits` |
| Benchmark memory | At most 64 MiB, checked against `MemAvailable` |
| Benchmark file | At most 1 GiB configured, additionally checked against free space |
| Anomaly detectors | 512 per monitor; rolling windows capped at 4096 samples and 24 h |
| Incident store | 200 incidents, 500 events each, 64 evidence entries per event |
| Persisted timeline queries | 1000 rows per query; incident pages 100 |
| Evidence bundles | 32 MiB compressed, 128 MiB decompressed, per-section caps |
| Replay | 100,000 frames, 4096 metrics, 0.1x-16x speed |
| Assistant statements | 64 statements, 2048 characters each |
| Topology | 4096 nodes, 256-character detail fields |
| Health profile | 256 components, 32 evidence entries each, 4 MiB JSON |
| Historical correlation | 12 series, 2000 points each, 128 results |
| Benchmark telemetry link | One window per persisted result; bounded report output |

## Deliberate simplifications

- One window with pages instead of many windows.
- One sampling worker instead of a thread per collector.
- JSON settings instead of a settings table; SQLite only for history and benchmark results.
- A typographic navigation marker system instead of mixed icon sets.
- System fonts resolved at startup instead of bundled font assets.

These follow the project principle: the simplest reliable implementation that satisfies the
requirements.
