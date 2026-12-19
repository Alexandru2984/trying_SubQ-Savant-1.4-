# Infrastructure evidence bundles

Multi-host investigations can be exported as portable JSON evidence bundles.

```bash
hardwarescope-collector evidence export --config collector.json \
  --host h_… --host h_… --from-ms 1700000000000 --to-ms 1700003600000 \
  --output incident.json

hardwarescope-collector evidence verify --input incident.json
```

## Contents

* Provenance: collector version, fleet schema version, export time, requested
  range, host count and the explicit integrity-vs-authentication note.
* Per host: stable host id, display metadata, group/environment/role, tags,
  OS/kernel/architecture, agent version, capabilities, clock quality, bounded
  samples, events, alert history, container metadata, systemd observations,
  latest service checks and detected missing intervals.
* Integrity: one SHA-256 per section (provenance and each host) and a manifest
  digest over format, version and section hashes.

## Deliberately excluded

Authentication tokens, enrollment credentials, host keys, the collector
master key, environment variables, application secrets, process command
lines, container environment/mounts/logs and unbounded service response
bodies. The export code never selects those columns.

## Import rules

* Maximum size 64 MiB, read with a limit.
* Format and version are checked; unknown versions are rejected.
* Every section hash and the manifest digest are recomputed.
* Counts, string lengths and numeric values are validated.
* Import produces data only. It cannot execute commands or change
  infrastructure configuration.

## Integrity is not authentication

A valid hash proves the JSON was not altered after sealing. It does not prove
who produced it: anyone can create a new bundle with new hashes. Treat imported
bundles as untrusted input and corroborate them with the original collector or
an out-of-band artifact identifier (for example a SHA-256 published separately).

## Missing data

Gaps longer than three expected sampling intervals are listed explicitly. A
bundle never fills gaps or presents incomplete history as complete.
