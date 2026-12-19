# Telemetry protocol

Version **1** (`hardwarescope::fleet::PROTOCOL_VERSION`).

## Framing

One frame is a 4-byte big-endian unsigned length followed by that many bytes
of UTF-8 JSON. Zero-length frames and frames above **1 MiB**
(`MAX_FRAME_BYTES`) are rejected before allocation. Connections are TLS; there
is no plaintext mode.

## Version policy

* The protocol number is present in every request and response.
* This collector accepts exactly versions `MIN_SUPPORTED..=PROTOCOL_VERSION`
  (currently 1..=1) and answers anything else with
  `unsupported_version`.
* Additive optional fields with serde defaults are backward compatible.
* Removing or reinterpreting a field, or changing authentication semantics,
  requires a new protocol version. The collector documents the range it
  accepts and never silently downgrades transport security.

## Client frame

```json
{
  "protocol": 1,
  "request_id": "r_…",
  "sent_at_ms": 1700000000000,
  "auth": {
    "host_id": "h_…",
    "key_generation": 1,
    "nonce": "…",
    "body_sha256": "…",
    "mac": "…"
  },
  "message": { "type": "telemetry", "...": "..." }
}
```

`auth` is absent only for enrollment.

### Authentication

* `body_sha256` is SHA-256 over the JSON serialization of `message`.
* The MAC is HMAC-SHA256 with the per-host key over:

```text
hardwarescope-request-v1
<host_id>
<key_generation>
<nonce>
<sent_at_ms>
<body_sha256>
```

* The collector rejects timestamps more than 300 s from its own clock,
  unknown/revoked/disabled hosts, stale key generations, body-hash mismatches,
  invalid MACs and replayed nonces. Comparisons are constant-time.
* Host keys are derived from the collector master key, the host id and the
  generation, so the database never stores a host secret.

## Client messages

| `type` | Purpose |
| --- | --- |
| `enroll` | Single-use token, stable host id and host registration metadata |
| `inventory` | Bounded static hardware/OS inventory and capability reports |
| `telemetry` | One batch of metric samples, events, anomalies, collector health, containers, services and service checks |
| `heartbeat` | Liveness, expected interval, spool depth and dropped-batch count |
| `status` | Agent version, uptime, CPU/RSS, spool and delivery counters |
| `benchmark_result` | Bounded outcome of a locally authorized benchmark |

Server heartbeat responses may carry `pending_benchmark`. It is a typed job,
not a command: the agent still needs a local-owner grant (see
[`docs/remote-benchmarks.md`](remote-benchmarks.md)).

There is deliberately **no command, shell, file, service-control or
configuration message** in either direction.

## Telemetry batch

Required fields:

* `batch_id` – unique client-generated id, used for duplicate suppression.
* `host_id` – stable host identity.
* `agent_instance_id` – per-process identity.
* `session_id` – per-boot/per-run session identity.
* `boot_id` – kernel boot id (optional for older agents).
* `sequence` – monotonic within a session.
* `collected_at_ms` – source collection time.
* `samples[]` – bounded metric samples.

Each sample carries `metric`, optional `device`, bounded `labels`, `unit`,
optional `value`, an explicit `availability`, `source` provenance and
`timestamp_ms`.

Rules:

* `availability = available` requires a finite `value`.
* Every other state must have **no value**. A missing sensor is never sent as
  `0`.
* Names are restricted to ASCII alphanumerics plus `.`, `_` and `-`; free-form
  strings are length-limited and may not contain NUL.
* At most 4096 samples, 256 events, 256 anomalies, 64 collector-health rows,
  256 container rows, 256 service rows and 64 service-check rows per batch.

## Server frame

```json
{
  "protocol": 1,
  "request_id": "r_…",
  "server_time_ms": 1700000000000,
  "status": "ok",
  "body": { "type": "ack", "batch_id": "b_…", "accepted_samples": 42, "duplicate": false, "server_time_ms": 1700000000000 }
}
```

Errors use `status: "error"` with a stable `code` (`bad_request`,
`unauthorized`, `forbidden`, `not_found`, `conflict`, `duplicate`,
`payload_too_large`, `unsupported_version`, `rate_limited`, `unavailable`,
`internal`) and a short message. Internal errors never expose database or
stack details.

## Time semantics

* The agent records when it collected a value; the collector records when it
  stored it (`ingested_at_ms` in storage).
* Agents are not assumed to have synchronized clocks. Request authentication
  allows a bounded skew, and correlation output carries explicit clock
  quality instead of assuming precision.
* Availability and alert durations use collector receipt time, not
  agent-reported timestamps, so a misconfigured agent clock cannot hide a
  sustained condition from the collector.

## Clock quality negotiation

Every heartbeat carries:

* `clock_quality` – `synchronized`, `unsynchronized` or `unknown`, derived from
  the agent's own OS clock discipline (`adjtimex` status on Linux; a failure is
  reported as unknown, never assumed synchronized).
* `clock_offset_ms` – the difference between the collector's `server_time_ms`
  and the agent's request timestamp. Positive means the agent is behind. It
  includes network delay, so it is an estimate, not an exact offset.

The collector stores these as ordinary bounded metric samples
(`agent.clock.synchronized`, `agent.clock.offset_ms`). Correlation classifies
a host as synchronized only when the OS reports discipline and the observed
difference is at most five seconds; differences above one minute are
unsynchronized; anything else is unknown. When clock quality is unknown and the
correlation window is tighter than the possible skew, findings are downgraded
to `insufficient_evidence` rather than presented as precise correlations.

## Duplicate and out-of-order delivery

* `batch_id` is the idempotency key. A retry gets an acknowledgment with
  `duplicate: true` and inserts nothing.
* Samples are stored and queried by their source timestamps, so late or
  out-of-order batches remain usable; they are not assumed to arrive in order.
* Host reboots change `boot_id` and `session_id`; counter resets are therefore
  attributable to a new session instead of being treated as negative deltas.

## Limits

See [`docs/agent-collector-security.md`](agent-collector-security.md) for the
threat model and [`docs/distributed-monitoring.md`](distributed-monitoring.md)
for deployment and privacy.
