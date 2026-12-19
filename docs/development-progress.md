# Development progress checkpoint

## Milestone

- Target: **HardwareScope 0.9.0** — Distributed Infrastructure Monitoring.
- Baseline: verified 0.8.0 at `76c00a2` (612 tests).
- Current tree: 0.9.0 implementation on `main`, uncommitted at the time of writing.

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
- `deploy/` example agent/collector configuration and least-privilege systemd
  units.
- Documentation: `distributed-monitoring.md`, `telemetry-protocol.md`,
  `agent-collector-security.md`, `agent-deployment.md`,
  `docker-systemd-monitoring.md`, `service-health-monitoring.md`,
  `fleet-alerting.md`, `infrastructure-evidence.md`.

## Active development task

Final 0.9.0 verification and packaging:

1. Full fmt/check/clippy/test run, including the headless no-default-features build.
2. Release build of all three binaries and a verified `dist/` archive.
3. Commit and (if a remote is available) verify CI against the final commit.
4. Record final counts, package hash and CI status here.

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
- Collector fleet database schema: 1 (`FLEET_SCHEMA_VERSION`).
- Desktop local history schema: unchanged at 8.
- Application version: 0.9.0.

## Verified results

```text
cargo fmt --all -- --check                         passed
cargo clippy --locked --all-targets -- -D warnings passed
cargo test --locked
  library:     615 passed, 0 failed
  binary:       88 passed, 0 failed
  integration:  13 passed, 0 failed
  total:       716 passed, 0 failed
```

The 0.8.0 baseline had 612 tests. This tree adds 104.

The multi-host integration test uses a real TLS collector and agents on
loopback with temporary databases: enrollment, unauthorized rejection, host
isolation, duplicate suppression, revocation, collector restart, bounded
offline spooling and reconnection, invalid payload rejection, and alert
fire/recovery.

## Known blockers and limitations

- No CI run has been performed for this commit in the current session; a push
  requires repository access and is reported honestly when available.
- One collector instance, no HA/replication.
- Clock quality is not yet negotiated; correlation reports it as unknown.
- The desktop Infrastructure page is read-only; remote replay and a full
  remote benchmark workflow are not implemented.
- Notification outbox schema exists, but no external delivery channel is
  implemented.
- Docker restart counts need inspect (which exposes environment data) and are
  therefore absent.
- Statistical anomaly events are stored but are not yet alert-rule metrics.
- The local assistant runtime remains owner-blocked and unchanged.

## Next concrete steps

1. Run the full verification command list.
2. Build release binaries and the distribution archive; record SHA-256.
3. Commit and verify CI.
