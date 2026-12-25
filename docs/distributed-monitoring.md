# Distributed infrastructure monitoring

HardwareScope 0.9.0 adds an **optional** distributed mode on top of the
standalone desktop application. Standalone monitoring remains the default and
needs no collector, account or network access.

## Components

| Component | Binary | Runs on | Purpose |
| --- | --- | --- | --- |
| Desktop | `hardwarescope` | Operator workstation | Standalone monitoring plus a read-only infrastructure workspace |
| Agent | `hardwarescope-agent` | Every authorized monitored host | Headless, read-only telemetry collection and outbound delivery |
| Collector | `hardwarescope-collector` | One self-hosted Linux host | Agent authentication, validation, storage, alerts and queries |
| Shared core | `hardwarescope` library | All of the above | The same hardware collectors, models and analytics |

All three binaries come from the same Cargo package. The library does not
depend on GPUI, so the headless binaries can be built without the desktop
feature:

```bash
cargo build --release --locked --no-default-features --bin hardwarescope-agent --bin hardwarescope-collector
cargo build --release --locked --bin hardwarescope
```

## Why one package instead of a workspace of micro-crates

The collectors, metric model, availability states and storage helpers are
already one library. Splitting them into separate crates would duplicate the
boundary or create artificial layers without a deployment benefit. The agent
and collector are additional binaries over the same proven core, and the
desktop is a feature-gated binary. A single collector process and one SQLite
database are sufficient for a homelab or a small VPS fleet; nothing here
requires Kubernetes, a message broker or an external database.

## Data flow

1. The agent samples local hardware through the shared collectors.
2. Samples are grouped into a bounded, versioned `TelemetryBatch`.
3. The batch is written to a bounded persistent spool (atomic files).
4. The agent connects **outbound** over TLS to the collector.
5. The collector verifies the host's HMAC authentication and anti-replay
   nonce, validates the payload and stores it transactionally.
6. Acknowledged batches are removed from the spool. Duplicate batch ids are
   acknowledged but stored once.
7. Alert rules are evaluated on ingestion and produce evidence-bearing alert
   events.
8. The desktop opens the collector database **read-only** for the
   Infrastructure workspace.

Monitored hosts never expose an inbound port, and the collector never
connects back to them.

## Host identity and enrollment

* Each agent generates a stable `h_…` identity once and stores it in a 0600
  file. It is independent of IP address, hostname and serial number, so a host
  that changes address keeps its identity.
* Enrollment uses a short-lived, single-use token. Only its SHA-256 hash is
  stored by the collector.
* The token is exchanged over a TLS connection whose server certificate is
  verified against the collector CA. The collector returns the per-host key
  only over that channel.
* A host credential has a generation number. Revocation increments it and
  immediately invalidates the old key.
* Rotation is performed by issuing a new single-use token for the existing
  host; the next enrollment increments the generation and replaces the key.
* A cloned VM that copies the identity file and key is detected as an
  identity conflict when an agent instance sends heartbeats again after
  another instance took over. Agent restarts and reboots are not conflicts.
  This is a detection aid, not perfect clone prevention; see the threat model.
* A running agent reports its hardware inventory when it starts and when it
  changes; the collector stores a new entry only for an actual change.

Host states are explicit: registered, authenticated/active, temporarily
disconnected, unreachable, unknown, disabled and revoked. "Unreachable" means
the collector has not heard from the agent; it does **not** prove the physical
machine is powered off.

## Bounded offline delivery

* Spool limits: maximum batch count, maximum bytes and maximum age
  (configuration fields `spool_max_batches`, `spool_max_bytes`,
  `spool_max_age_ms`).
* When a limit forces data out, an explicit loss record is written. The agent
  never pretends the history is complete.
* Retry uses exponential backoff with jitter, capped by `retry.max_ms`.
* A batch the collector refuses as invalid is moved aside as `corrupt-…` in
  the spool directory (at most 64 are kept) and counted as dropped, so it does
  not block later telemetry. Every other failure is retried.
* Batches are written atomically (temp file, fsync, rename), so an interrupted
  write cannot produce a half batch.
* Duplicate delivery is suppressed by the collector's `batch_id` primary key.

## Multi-host storage

The collector owns `fleet.db` (SQLite, schema version 4, WAL). It is separate
from the desktop's local history database. Tables include hosts, enrollment
tokens, telemetry batches, samples, events, anomalies, collector health,
heartbeats, agent status, containers, services, service checks, alert rules
and events, maintenance windows and notification outbox rows.

Every read and write is scoped by `host_id`; one host's data cannot leak into
another host's query. Removing a host is an explicit, confirmed operation that
deletes its telemetry transactionally. Revocation keeps history.

## Configuration

Example files live in [`deploy/`](../deploy):

* `agent.example.json` – collector endpoint, spool limits, collector switches,
  Docker/systemd/health-check settings.
* `collector.example.json` – loopback listen address, data directory, limits
  and retention.

Generate starting files with:

```bash
hardwarescope-agent example-config --output agent.json
hardwarescope-collector init --data-dir collector-data
```

Validate before starting:

```bash
hardwarescope-agent config validate --config agent.json
hardwarescope-collector config validate --config collector-data/collector.json
```

Secrets are never stored in configuration. The agent key is in
`credential_file` (0600) and the collector master key is in
`data_dir/master.key` (0600). Example files contain placeholders only.

## Deployment outline

```bash
# Collector host
hardwarescope-collector init --data-dir /var/lib/hardwarescope-collector
hardwarescope-collector run --config /var/lib/hardwarescope-collector/collector.json

# One token per agent, printed once
hardwarescope-collector enrollment create \
  --config /var/lib/hardwarescope-collector/collector.json --ttl-seconds 900

# Agent host
hardwarescope-agent enroll --config /etc/hardwarescope/agent.json --token 'hs_enroll_…' --name web-1
hardwarescope-agent run --config /etc/hardwarescope/agent.json
```

The example systemd units in [`deploy/systemd/`](../deploy/systemd) run both
services as dedicated unprivileged users. Installation is documented in
[`docs/agent-deployment.md`](agent-deployment.md).

The collector listens on loopback by default. Exposing it to another network
is an explicit deployment decision: use a private network or a reverse proxy
that terminates a separately managed certificate, and never disable
certificate verification. HardwareScope does not modify an existing NGINX,
firewall, DNS, Cloudflare or VPS configuration.

## Privacy

* No telemetry is sent anywhere unless an operator runs a collector and
  enrolls an agent.
* No accounts, analytics or cloud service exist.
* Inventory reports contain hardware and OS metadata, not serial numbers,
  machine ids, usernames, MAC addresses or command lines.
* Mount points under `/home/<user>` are redacted before transmission.
* Docker monitoring never reads environment variables, secrets, mounts or
  logs. Evidence bundles exclude credentials and keys by construction.
* Reports and evidence bundles state explicitly that integrity hashes are not
  authentication.

## CLI quick reference

Agent: `config validate`, `capabilities`, `enroll`, `run`, `status`,
`spool inspect`, `spool clear-loss-records`, `example-config`, `--version`.

Collector: `init`, `config validate`, `run`, `host list|show|revoke|disable|enable|remove`,
`enrollment create`, `health`, `query samples|events`, `alerts rules|add-rule|open|ack|silence|maintenance`,
`evidence export|verify`, `report capacity`, `--version`.

## Limitations

* One collector SQLite database. Active/passive HA is supported through a
  shared data directory and an exclusive lease file; there is no multi-writer
  replication or quorum. See
  [`docs/collector-high-availability.md`](collector-high-availability.md).
* Clock quality is negotiated from the agent's OS clock discipline and the
  observed collector/agent wall-clock difference. Correlation uses it instead
  of assuming synchronized clocks; the offset estimate includes network delay.
* The desktop Infrastructure workspace is read-only and includes a per-host
  remote investigation (metric chart, anomaly list, cross-host correlation
  findings, timeline anchoring, before/during/after comparison, step and timed
  replay and verified evidence export). Remote benchmark execution is not
  implemented.
* Docker and systemd monitoring require explicit opt-in and, for Docker,
  access to the Docker socket. Unavailable access is reported as unsupported
  instead of broadening privileges.
