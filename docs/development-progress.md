# Development progress checkpoint

## Milestone

- Target: **HardwareScope 0.10.0** — Unified Hardware and Firmware Intelligence.
- Baseline: verified 0.9.0 at `52581e1` (743 tests).
- Current tree: 0.10.0 on `main`.

## 0.10.0 stages

| Stage | Status | Evidence |
| --- | --- | --- |
| 1. Baseline audit and FirmwareScope contract inspection | Done | FirmwareScope repo at `665fcae` inspected read-only; 0.9.0 package SHA-256 re-verified |
| 2. Rust exchange implementation and golden fixtures | Done | `src/exchange/`; 8 valid, 6 invalid fixtures agree; legacy conversion; `tests/firmwarescope_contract.rs` |
| 3. Real hardware observation export and metadata import | Done | Platform/telemetry/benchmark export; local schema v9 persists observations, imports (SHA-256 dedupe), revision history and discrepancies; CLI record/import/history; migration test from v8 |
| 4. Firmware intelligence and cross-domain investigation | Done with documented limit | Native GPUI Firmware workspace; discrepancy matrix; firmware context and evidence bundle sections; persistent analyst hypotheses with cross-domain supporting/contradicting/contextual links, derived status, local resolution states, Investigation panel and CLI. Collector-only evidence classes are reported as unverified rather than assumed valid |
| 5. Distributed benchmark GPUI and authorization lifecycle | Partial | Infrastructure dashboard plus typed submit/cancel form over the authenticated management endpoint; owner-signed grant backend and replay protection preserved | GPUI does not create owner grants; cancellation is limited to queued requests |
| 6. Fleet reliability, privacy, persistence and recovery | Done with documented limit | Reconnect, spool replay/loss, duplicates, clock skew, migrations, certificate errors, revocation, rate limits, interrupted jobs and restart tests; two-instance HA on shared storage | Real multi-machine HA acceptance remains blocked on an authorized environment |
| 7. Actual interoperability acceptance, performance and release | Done | Forward acceptance by the C++ validator and reverse acceptance of a real C++ `interop export` through the Rust validator/store (matching canonical SHA-256); golden fixtures; performance and feature matrix; 0.10.0 release archive | FirmwareScope was built from the immutable commit in a temp copy because the signed package was unavailable; no multi-machine HA claim |

## Implemented for 0.9.0

- `src/fleet/` shared distributed core: versioned protocol, host identity,
  HMAC authentication, TLS transport, agent, collector, multi-host storage,
  bounded spool, alerting, correlation, capacity reports and evidence bundles.
- Headless binaries `hardwarescope-agent` and `hardwarescope-collector`; GPUI is
  an optional default `desktop` feature so server builds compile no GUI stack.
- Docker (read-only GET only), systemd (opt-in bounded `systemctl show`) and
  explicit service health checks (HTTP/HTTPS/TCP, no redirects or scanning).
- GPUI Infrastructure workspace (`Page::Fleet`) reading the collector database
  read-only, with host totals, availability, alerts, events, containers,
  services and checks; explicit error state when no database is configured.
- Per-host remote investigation in the Infrastructure workspace: metric
  selection, interactive chart, anomaly list, timeline anchoring,
  before/during/after statistics, step and timed replay and verified evidence
  export.
- Cross-host correlation findings (evidence class, hosts, supporting and
  contradicting observations, clock quality) surfaced in the investigation.
- Clock quality negotiation: the agent reports OS clock discipline and the
  observed collector offset in heartbeats; the collector stores bounded
  samples and correlation uses them.
- Optional bounded webhook notifications for fleet alerts, disabled by
  default, with dedup, rate limiting, retries, recorded status and test CLI.
- Active/passive collector HA with a kernel-held `flock` lease on shared
  storage, informational lease metadata and a standby that serves only after
  acquiring leadership.
- Local-owner-authorized remote benchmark requests: typed bounded jobs relayed
  by the collector, Ed25519 owner grants verified by the agent, a local policy
  allow-list and limits, replay protection and bounded result submission. The
  protocol still has no shell, file or service command.
- Collector schema v2 with transactionally migrated benchmark request rows.
- `deploy/` example agent/collector configuration and least-privilege systemd
  units.
- Documentation: `distributed-monitoring.md`, `telemetry-protocol.md`,
  `agent-collector-security.md`, `agent-deployment.md`,
  `docker-systemd-monitoring.md`, `service-health-monitoring.md`,
  `fleet-alerting.md`, `infrastructure-evidence.md`.

## Active development task

0.9.0 implementation and verification are complete. Remaining work is owner
decisions (licensing, public release, production deployment authorization) and
the documented limitations below.

## Next concrete steps

1. Owner review of the distributed design and the deployment artifacts.
2. Owner decision on licensing before any public release.
3. Optional follow-ups: collector HA, clock-quality negotiation, remote
   replay/benchmark workspace, notification delivery, and alerting on
   statistical anomaly events.

## Key files

- `src/fleet/{protocol,identity,crypto,config,transport,storage,spool,agent,collector}.rs`
- `src/fleet/{alerts,correlate,report,evidence,docker,systemd,service_health}.rs`
- `src/bin/hardwarescope-agent.rs`, `src/bin/hardwarescope-collector.rs`
- `src/app/fleet.rs`, `src/ui/pages/fleet.rs`
- `tests/fleet_integration.rs`, `tests/fleet_cli.rs`
- `deploy/`, `docs/distributed-monitoring.md`, `docs/telemetry-protocol.md`

## Architectural decisions

- One Cargo package: the collectors are already one library, so extra
  binaries reuse it instead of duplicating hardware code or inventing crates.
- One collector process and one SQLite database for homelab/small-VPS scale;
  no broker, Kubernetes or external database.
- Agents only initiate outbound TLS connections. The protocol has no command
  variant, so remote administration is structurally absent.
- TLS is rustls with a collector CA; request authentication is HMAC-SHA256
  over a canonical context plus body hash and anti-replay nonce. Host keys are
  derived from a 0600 master key and never stored in the database.
- Telemetry is stored per host with source and ingestion timestamps; missing
  sensor values remain explicit availability states, never zero.
- Availability "unreachable" means no recent agent contact, not a powered-off
  host.
- Alerts are deterministic and evidence-bearing; correlation never claims
  causation from coincidence.
- The desktop only reads `fleet.db`; it never migrates or writes collector
  data. Imported evidence is untrusted data.

## Protocol and schema versions

- Telemetry protocol: 1 (`PROTOCOL_VERSION`).
- Collector fleet database schema: 3 (`FLEET_SCHEMA_VERSION`).
- Desktop local history schema: 11 (firmware intelligence v9, campaigns v10, hypotheses v11; migrations preserve existing data).
- Application version: 0.9.0.

## Verified results

```text
cargo fmt --all -- --check                         passed
cargo clippy --locked --all-targets -- -D warnings passed
cargo test --locked
  library:     674 passed, 0 failed
  binary:      104 passed, 0 failed
  integration:  41 passed, 0 failed
  total:       819 passed, 0 failed
GitHub Actions CI                                 passed (run 50650170714, commit ce6e2e4)
```

The 0.9.0 baseline had 743 tests. This tree adds 76.

The multi-host integration test uses a real TLS collector and agents on
loopback with temporary databases: enrollment, unauthorized rejection, host
isolation, duplicate suppression, revocation, collector restart, bounded
offline spooling and reconnection, invalid payload rejection, and alert
fire/recovery.

## Known blockers and limitations

- One collector writer, with optional active/passive HA on shared storage.
  There is no quorum, fencing or multi-writer replication; HA depends on
  correct POSIX locking on the shared filesystem.
- Clock quality is not yet negotiated; correlation reports it as unknown.
- The desktop Infrastructure page is read-only and now supports per-host
  remote investigation with metric charts, anomalies, cross-host correlation
  findings, timeline anchoring, before/during/after comparison, step and timed
  replay and evidence export; remote benchmark execution is not implemented.
- Clock quality is negotiated from the agent's OS clock discipline and the
  collector/agent wall-clock difference. The offset estimate includes network
  delay, so it is a quality signal, not an exact time offset.
- Notification delivery is optional and webhook-only; no email channel is
  implemented.
- Docker restart counts need inspect (which exposes environment data) and are
  therefore absent.
- Statistical anomaly events are stored but are not yet alert-rule metrics.
- The local assistant runtime remains owner-blocked and unchanged.
