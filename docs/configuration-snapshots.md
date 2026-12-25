# Configuration snapshots and change detection

HardwareScope 1.1.0 development adds a persistent, bounded view of the hardware
and software configuration that read-only collectors actually observed. It is
implemented in `src/configuration.rs` and persisted in the local history
database (schema v12).

## What a snapshot contains

| Field | Meaning |
| --- | --- |
| `format_version` | Version of the snapshot document; a newer document is refused rather than partially interpreted |
| `observed_at_ms` | Newest observation time of the inventory/snapshot pair |
| `app_version` | Producing HardwareScope version |
| `environment` | OS, kernel, architecture, virtualization and container attributes |
| `components` | Bounded, sorted component identities with attributes |
| `capabilities` | Reused `topology::HardwareTopology` capability reports |
| `unavailable_subsystems` | Subsystems that a collector error or memory-device state could not enumerate |
| `limitations` | Explicit collection limitations |

Each attribute carries a value, an [`Availability`](../src/model/availability.rs)
state and a source label. A missing value is `None` with an unavailable state,
never a numerical zero.

## Identity

- Stable identities come from kernel/DMI/PCI keys: CPU package and core ids,
  logical processor numbers, cache CPU lists, GPU ids, block-device names,
  interface names, PCI addresses, USB topology names and memory-module slots.
- When no stable key is exposed (for example a memory module without a slot
  string), the component is marked `IdentityScope::SessionLocal`. It must not be
  used to claim that a device persisted across enumerations.
- Components are sorted by id and deduplicated, so the document is
  deterministic.
- Serial numbers, UUIDs and hostnames are not included.

## Change detection

`configuration::diff(previous, current)` reports:

- component additions and disappearances,
- attribute changes and availability changes,
- categories for component addition/disappearance, driver, firmware, memory
  configuration, storage configuration, sensor availability and OS
  environment.

A disappearance is `Observed` only when the current snapshot could enumerate
that subsystem. If a collector error or an unavailable memory inventory affected
it, the change is `Uncertain` with an explanation. A change near a performance
difference is an association, never a causal claim.

## Storage

Schema v12 adds:

```sql
CREATE TABLE configuration_snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    observed_at_ms INTEGER NOT NULL,
    app_version TEXT NOT NULL,
    format_version INTEGER NOT NULL,
    digest TEXT NOT NULL UNIQUE,
    component_count INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX configuration_snapshots_time
    ON configuration_snapshots (observed_at_ms DESC, id DESC);
```

- Identical documents are deduplicated by their canonical SHA-256 digest.
- Listing is bounded (1–100 rows).
- Payloads are revalidated on load; a corrupt row is an explicit error.
- The newest 1,000 snapshots are kept, independently of recordings; saving
  another one removes the oldest.
- The migration is additive and transactional; a v11 database keeps all
  recordings, incidents, benchmarks and firmware metadata.

## CLI

```bash
hardwarescope configuration capture [--database PATH] [--json]
hardwarescope configuration list [--limit N] [--database PATH] [--json]
hardwarescope configuration show ID [--database PATH] [--json]
hardwarescope configuration diff FROM TO [--database PATH] [--json]
```

`capture` performs a real read-only inventory and a two-sample telemetry
snapshot, then stores the result. It never requires root.

## Known limitations

- Topology edges are persisted inside the snapshot payload (`EdgeEvidence`) with
  relation, certainty, provenance and observation time; they are not yet a
  separately queryable table.
- All currently emitted edges are kernel-reported (`Observed`). The model can
  represent `Inferred` and `Uncertain`, but no current edge claims them.
- A snapshot is a point-in-time observation. Enumeration-order changes on
  hardware without stable keys can appear as removals plus additions, which is
  why session-local identity is labelled explicitly.
- Capability states are reused from topology; they are not independent proof
  that a subsystem is healthy.
