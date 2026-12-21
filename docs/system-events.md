# System events and the diagnostic timeline

HardwareScope 1.1.0 development adds a bounded, read-only event model and a
temporally aligned diagnostic timeline (`src/system_events.rs`). CLI:
`hardwarescope timeline`.

## Event model

`SystemEvent` records:

| Field | Meaning |
| --- | --- |
| `id` | Deterministic SHA-256 prefix over kind, source, time, subject and summary |
| `kind` | Boot, shutdown, suspend/resume, device add/remove, driver change, thermal, storage, power source, filesystem, network, clock discontinuity, collection gap, sensor availability |
| `source` | `proc`, `sysfs`, `power_supply`, `thermal`, `application`, `benchmark` or `synthetic` |
| `at_ms` | Wall-clock observation time (Unix ms) |
| `monotonic_ms` | Monotonic source time, when available |
| `subject` | Bounded stable identifier |
| `summary`, `evidence` | Bounded text |
| `severity`, `availability` | Reused diagnostic semantics |
| `synthetic` | True only for scenario/test data |

No source requires root. Kernel logs (`dmesg`/`/dev/kmsg`) and journal content
are **not** read. The implemented real collectors are:

- boot time from `/proc/stat` `btime`;
- debounced sysfs hotplug batches (`from_hotplug_batch`, monotonic batch time
  plus a supplied wall time);
- the existing battery/power, network, filesystem, USB and PCIe-link
  state-change detectors through `SystemEvent::from_incident_event`, which
  preserves their summary, evidence and provenance and maps them to
  power-source, network, storage, device-change or collection-gap events.

The adapter is a representation change, not a new measurement source; it adds
no privileges and no new remote data.

## Temporal alignment

Events are processed in collection order:

1. Duplicate ids are ignored and counted.
2. A zero timestamp is kept but marked `Uncertain` (never silently dropped).
3. A backward wall-clock jump larger than the tolerance (default 2 s) is
   compensated so the timeline keeps its order. The event is marked `Clamped`
   and the cumulative offset is recorded; the original `at_ms` is preserved.
4. An event beyond `now + tolerance` is clamped to `now` and marked `Uncertain`.
5. Monotonic timestamps, when present, corroborate ordering. A contradiction
   marks the event `Uncertain` instead of trusting either clock.
6. The result is sorted by effective time and id.

Alignment never rewrites an event and never claims the wall clock was correct.

## Timeline

`build_timeline` merges, sorts, deduplicates and bounds:

- aligned system events,
- diagnostic findings (`Derived`),
- behavioral profile revisions (`Derived`),
- configuration changes (`Observed` or `Uncertain`),
- benchmark markers (`Observed`).

Certainty is explicit: `Observed`, `Derived`, `Associated` or `Uncertain`.
Association is never presented as causation. The timeline is capped at 8,192
entries with an explicit truncation note, supports an inclusive display range,
and is deterministic for identical inputs.

## CLI

```bash
hardwarescope timeline [--database PATH] [--from MS] [--to MS] [--limit N] [--json]
```

Text mode prints the newest `--limit` entries (default 100) in chronological
order. JSON mode returns the whole bounded timeline with the alignment report.

## Known limitations

- Physical suspend/resume and device events are only as good as the existing
  detectors; there is no privileged kernel-log collection.
- Alignment cannot recover the true time of an event recorded during a clock
  jump; it only preserves order and marks uncertainty.
- Benchmark markers currently carry the stored result id and workload, not a
  full re-comparison.
- The timeline is a navigation aid, not a diagnosis.
