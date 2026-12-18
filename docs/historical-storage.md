# Historical storage and aggregation

HardwareScope keeps opt-in recordings in a local SQLite database. Version 0.7.0
raises the schema from v5 to v6 with an additive migration; no 0.6.0 table or row
is rewritten or removed.

## Raw samples

The existing `samples` table remains the source of truth:

```sql
samples(session_id, metric_id, timestamp_ms, value,
        PRIMARY KEY (session_id, metric_id, timestamp_ms))
```

`value` is nullable: `NULL` is an explicit unavailable observation, never zero.
The composite primary key serves per-metric time-range scans, and
`samples_session_time` serves time-ordered scans across metrics. Query helpers
apply inclusive ranges, validate timestamps and cap returned points.

## New v6 tables

- `incidents`: bounded metadata plus a stable external identifier, time range,
  severity, status, title key, summary, components JSON, optional session link
  and creation time.
- `incident_events`: one row per evidence-bearing event, indexed by time,
  component, category, severity and incident. Evidence is validated JSON.
- `incident_diagnoses`: bounded diagnosis JSON attached to an incident.
- `metric_aggregates`: per-session, per-metric, per-resolution buckets with
  minimum, maximum, mean, bounded p95, valid count and missing count.

All incident tables use bounded text and payload sizes. Session deletion uses
`ON DELETE SET NULL` for incident session links and `ON DELETE CASCADE` for
aggregates; raw recordings are never silently deleted by aggregate maintenance.

## Multi-resolution aggregates

Supported resolutions are 10 s, 60 s and 5 min by default, with the storage API
accepting 1 s to 1 h. Rebuilding one resolution:

1. runs in one transaction for the requested session/resolution;
2. deletes only that resolution's previous aggregate rows;
3. streams raw samples ordered by metric and time;
4. groups them into buckets without loading the whole recording;
5. preserves min/max/mean, valid and missing counts;
6. computes nearest-rank p95 from at most 8192 retained values per bucket; if a
   bucket exceeds that bound, p95 is left unavailable rather than invented.

Rebuilds are explicit and run on a named background worker from the History
workspace. Raw samples are untouched and rebuilding is idempotent.

## Querying

`Storage::query_aggregates` reads buckets overlapping an inclusive time range
with a hard limit. `Storage::aggregate_resolutions` lists built resolutions.
Exact statistics over raw samples remain available through the existing
`metric_summary_range` API.

## Migration and recovery

The v6 migration uses `CREATE TABLE/INDEX IF NOT EXISTS` inside a transaction and
sets `PRAGMA user_version = 6` last. A v1 database migrates through 2..6 in
order. Read-only opens do not migrate and reject a newer schema. Interrupted
recording recovery and profile ownership are unchanged. `Storage::integrity_check`
runs SQLite's bounded `quick_check`.

The existing backup validator accepts schemas up to the compiled schema version;
an older HardwareScope binary will reject a v6 database rather than misread it.
