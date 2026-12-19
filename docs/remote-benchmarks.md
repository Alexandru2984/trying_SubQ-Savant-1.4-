# Remote benchmark requests and local-owner authorization

Remote benchmark execution is deliberately **not** a remote administration
channel. The collector can queue a typed, bounded benchmark request, but the
agent runs it only when the local owner on that machine has signed that exact
request.

## Flow

1. An operator with collector access queues a request:

   ```bash
   hardwarescope-collector benchmarks request --config collector.json \
     --host h_… --workload cpu_integer --duration-ms 5000 --threads 1
   ```

2. The agent receives the pending job in a heartbeat response
   (`pending_benchmark`). It never acts on it without a grant.

3. On the monitored host, the local owner reviews and authorizes it:

   ```bash
   # Once: create an Ed25519 owner key (private key 0600).
   hardwarescope-agent benchmark init-key --private /root/hs-owner.key

   # Put the public key in the agent's remote_benchmark.owner_public_key.

   # Inspect the queued request and save it for signing.
   hardwarescope-agent benchmark inspect --config agent.json --json > request.json

   # After reviewing it:
   hardwarescope-agent benchmark authorize --config agent.json \
     --key /root/hs-owner.key --request request.json --confirm
   ```

4. The agent verifies the grant against its local policy and the configured
   public key, runs the existing bounded benchmark API, and submits a bounded
   result to the collector.

## Why this design

* The collector knows each agent's host key, so a collector-signed grant would
  not prove local consent. The owner key is independent and its private half
  never leaves the host.
* Requests are typed fields (`workload`, `duration_ms`, `threads`,
  `storage_file_bytes`, timestamps, nonce), never a command line. There is no
  shell, file, service or package operation.
* The exact request fields are signed. Changing any field invalidates the
  grant.
* Used nonces are recorded, so one grant cannot be replayed.
* The agent re-enforces local limits even if the collector asks for more:
  duration, threads, storage bytes, workload allow-list and a required
  storage directory for storage workloads. Over-limit requests are rejected,
  not silently clamped into a run.
* Waiting for a grant leaves the collector request pending; it is not consumed
  by a rejection.

## Configuration

```json
"remote_benchmark": {
  "enabled": true,
  "owner_public_key": "<hex ed25519 public key>",
  "authorization_file": "/var/lib/hardwarescope-agent/benchmark-grants.json",
  "used_grants_file": "/var/lib/hardwarescope-agent/benchmark-used.json",
  "max_duration_ms": 30000,
  "max_threads": 4,
  "max_storage_bytes": 67108864,
  "allowed_workloads": ["cpu_integer", "cpu_float", "memory_copy"],
  "storage_dir": null
}
```

Disabled by default. An empty `allowed_workloads` allows only CPU/memory
workloads; storage and GPU workloads need explicit entries. GPU benchmarks are
not appropriate for unattended remote execution because the agent must not wake
a suspended discrete GPU.

## Collector administration

```bash
hardwarescope-collector benchmarks list --config collector.json --host h_…
hardwarescope-collector benchmarks list --config collector.json --json
```

Queued requests expire (default 15 minutes, configurable per request) and can
be marked expired explicitly. Requests and results are host-scoped in the
database.

## Limitations

- There is no GPUI screen for requesting or reviewing benchmark jobs yet; the
  workflow is CLI-only.
- The local owner must have access to the monitored host to sign a grant.
- A compromised agent process could read the public key but not forge grants;
  a compromised host with the private key can sign anything the owner could.
- The collector stores only a bounded result summary (maximum 64 KiB JSON);
  it does not receive raw telemetry from the benchmark unless the agent sends
  ordinary telemetry batches separately.
- Multi-machine validation of this workflow has not been performed; the
  automated tests use a real TLS collector and agent on loopback.
