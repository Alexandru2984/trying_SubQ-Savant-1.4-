# Collector high availability

HardwareScope supports **active/passive** collector HA on shared storage. It
is deliberately simple: two collector processes share one data directory and
one lease file, and exactly one serves at a time.

## Semantics

* The lease is an exclusive `flock` on `ha.lease_path`. The kernel releases it
  automatically when the leader process exits, so failover does not depend on
  a timeout or a wall clock.
* Lease metadata (`instance_name`, timestamps, pid) is written for operators
  and diagnostics but is **informational only**. A standby never takes over
  because a timestamp looks expired; it takes over only after acquiring the
  lock.
* The standby does not bind the listening socket. After the leader exits, the
  standby acquires the lease, binds the same address and serves with the same
  database, master key and TLS material.
* Agents keep their bounded offline spool during the short failover gap and
  retry with backoff. Duplicate batches are suppressed by `batch_id`.
* The shared data directory contains `fleet.db` (WAL), `master.key` and the
  CA/server certificate. It must be on storage with correct POSIX advisory
  locking.

## Configuration

```json
"ha": {
  "lease_path": "/srv/hardwarescope-shared/collector.lease",
  "instance_name": "collector-a",
  "lease_ttl_ms": 30000,
  "poll_ms": 500
}
```

Both instances use the same `data_dir` and `lease_path` with distinct
`instance_name` values. Start the first instance before the second so PKI
material is created once; concurrent first-time generation is not coordinated.

## What HA covers and does not cover

Covered:

* Collector process failure or planned restart: the standby takes over.
* No split brain while the shared filesystem honors advisory locks.
* Continued agent delivery through the shared database and spool.

Not covered:

* Storage failure or database corruption (use backups; `storage inspect` and
  integrity checks).
* A filesystem or hypervisor that does not honor `flock` (for example some
  network filesystems). SQLite WAL is not supported over NFS. If locking is
  uncertain, run a single collector.
* Quorum/fencing against a partitioned leader that still holds a lock on a
  different view of storage. There is no STONITH or distributed consensus.
* Load balancing or multiple concurrent writers.
* Automatic certificate regeneration or key rotation across nodes.

## Verification

`tests/fleet_ha.rs` starts two supervisors in one process with independent
SQLite connections and independent lease file descriptors (matching
cross-process `flock` semantics). It verifies that the second instance stays
standby even with expired-looking metadata, that it becomes leader after the
first shuts down, that lease metadata names the new leader, that the port is
rebound, and that the same agent can continue delivering into the shared
database. This is local validation; it has not been run on two physical
machines.
