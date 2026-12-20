# Multi-machine collector HA acceptance runbook

Status: **not executed**. Only the local two-instance test
(`tests/fleet_ha.rs`) has run. This document prepares an authorized
multi-machine exercise; it is not evidence that one happened.

## What the owner must provide

1. **Two Linux machines or VMs** (physical separation preferred) that the
   owner authorizes for testing, with HardwareScope installed.
2. **A shared data directory** visible to both nodes, containing `fleet.db`,
   `master.key` and the TLS material. The filesystem must provide correct POSIX
   advisory locks (`flock`) and coherent SQLite file locking. Do not use NFS
   with SQLite WAL. A block device/filesystem designed for shared use, or a
   single node with a second process for the local half of the test, must be
   explicitly approved.
3. **A stable address agents can reach** across failover: a floating VIP, a
   DNS name updated by the owner, or a reverse proxy the owner controls.
   HardwareScope does not manage networking, DNS, firewalls or certificates
   for this.
4. **A maintenance window and approval** for the two test nodes.
5. **No production VPS access is required** to complete the development
   milestone.

## Topology

```
                 agents (TLS, outbound)
                          |
                 stable VIP / DNS :8787
                    /              \
        collector A (leader)   collector B (standby)
                    \              /
              shared data directory + lease file
```

Both collectors use the same `data_dir`, the same `ha.lease_path`, the same
listen address on their own interfaces, and distinct `ha.instance_name`
values.

## Preconditions

- Back up any existing collector database; do not run this against production
  data.
- Verify the shared filesystem actually honors `flock` from both nodes before
  starting (for example with a small `flock(1)` test).
- Verify both nodes resolve the same CA and the certificate's `server_name`.
- Record the HardwareScope commit and binary SHA-256 on both nodes.

## Procedure

1. Start collector A.

   ```bash
   hardwarescope-collector run --config /shared/collector.json
   # expected: "collector leader, listening on https://…"
   ```

2. Start collector B.

   ```bash
   hardwarescope-collector run --config /shared/collector.json
   # expected: "collector standby"
   ```

3. Confirm only A holds the lease (from a node with access):

   ```bash
   flock -n /shared/collector.lease true && echo "UNEXPECTED: lease is free" || echo "lease held"
   cat /shared/collector.lease   # informational metadata: instance_name = A
   ```

4. Enroll one agent and deliver telemetry through the stable address.

   ```bash
   hardwarescope-collector enrollment create --config /shared/collector.json
   hardwarescope-agent enroll --config agent.json --token 'hs_enroll_…' --name ha-test-1
   hardwarescope-agent run --config agent.json
   ```

5. Confirm samples and the host in the collector database.

6. **Kill** A without a clean shutdown to exercise kernel lock release:

   ```bash
   kill -9 <collector-a-pid>
   ```

7. Within `ha.poll_ms` plus startup time, B must report leadership and bind
   the address. Record the timestamps.

8. Confirm no split brain: the lease is held exactly once, and A is no longer
   listening. Agent telemetry buffered during the gap must be delivered
   afterwards (bounded spool), with duplicates suppressed.

9. Run database integrity and record host/sample counts:

   ```bash
   hardwarescope-collector health --config /shared/collector.json --json
   ```

10. Restart A; it must come up as standby (B keeps leadership).

11. Repeat with a clean `SIGTERM` shutdown and, if the owner approves, a
    network partition. A partition **without** a quorum/fencing design may
    permit both nodes to believe they hold storage; document the result rather
    than claiming safety.

## Evidence to collect

- Collector stdout/stderr from both nodes.
- `ha.lease` metadata before and after each step.
- `health --json` and database integrity output.
- Agent spool statistics and dropped-batch counters.
- Timeline of kill, takeover and delivery.
- Exact hardware, OS, filesystem and storage configuration.

## What a pass would prove

- Two real processes on two machines serialize leadership using shared
  storage locks.
- Agents continue delivering after failover.
- The standby does not bind while the leader lives.

## What it would not prove

- Safety on a filesystem with broken locks.
- Split-brain prevention under network partition without fencing/quorum.
- Active/active availability or horizontal scale.
- Correctness of a signed FirmwareScope package or any unrelated feature.

Until this runbook is executed and its evidence recorded, HardwareScope
claims only local two-instance HA simulation.
