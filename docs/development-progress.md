# Development progress checkpoint

## Milestone

- Target: **HardwareScope 1.0.0-rc.1** — production readiness and reliability engineering.
- Baseline: verified 0.10.0 at `c096c20` (828 tests).
- Current tree: `1.0.0-rc.1` on `main`.

## 1.0.0-rc.1 stages

| Stage | Status | Evidence |
| --- | --- | --- |
| 1. Baseline audit and dependency map | Done | Clean tree; 828 baseline tests reproduced (679 library, 106 binary, 43 integration) |
| 2. Reliability fixes | Done | Retention window clamp, honest interrupted-session end time, transactional v2 migration; regression tests |
| 3. Storage and backup qualification | Done | Read-only `inspect_backup`, CLI create/inspect/restore dry-run, active-profile refusal, tamper rejection; `tests/support_cli.rs` |
| 4. Diagnostics and support report | Done | `src/doctor.rs`: version, build features, collector interfaces, settings validity, database integrity/schema/sessions, known limitations; text and JSON |
| 5. FirmwareScope contract preservation | Done | 80/80 canonical vectors, 32/32 document cases, 9 contract tests, 3 rc3 conformance tests |
| 6. Documentation reconciliation | Done | README, CHANGELOG, milestone checklist, release readiness, FirmwareScope handoff |
| 7. Performance and packaging | Done | Release measurements in `docs/performance-1.0.0-rc.1.md`; archive and SHA-256 in `dist/` |

## Implemented architecture (unchanged)

- One Cargo package: the `hardwarescope` library plus `hardwarescope`,
  `hardwarescope-agent` and `hardwarescope-collector` binaries.
- Layering: `platform` (raw Linux interfaces) → `model` (metrics, snapshots) →
  `sampling` → `history`/`storage`/`report`/`benchmark` → `ui` (GPUI) and `cli`.
- The UI never reads `/proc` or `/sys` directly.
- Distributed mode is optional: agents initiate outbound TLS only, the
  collector stores SQLite, and the desktop reads `fleet.db` read-only.

## Active development task

The locally actionable RC work is complete. Remaining items are owner or
external gates (see `docs/milestone-checklist.md`) and the documented
limitations in `docs/release-readiness-1.0.0-rc.1.md`.

## Next concrete steps

1. Owner review of the RC, documentation and acceptance checklist.
2. Owner decision on licensing, signing and public distribution.
3. Optional external acceptance: multi-machine HA, physical desktop and
   FirmwareScope script update.
4. Promote to 1.0.0 only after owner approval.

## Key files

- `src/doctor.rs`, `src/cli.rs`, `src/backup.rs`, `src/storage.rs`
- `src/fleet/{protocol,identity,crypto,config,transport,storage,spool,agent,collector}.rs`
- `src/bin/hardwarescope-agent.rs`, `src/bin/hardwarescope-collector.rs`
- `tests/support_cli.rs`, `tests/fleet_integration.rs`, `tests/firmwarescope_contract.rs`
- `docs/release-readiness-1.0.0-rc.1.md`, `docs/checkpoint.md`

## Architectural decisions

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
- Desktop local history schema: 11.
- FirmwareScope exchange contract: v1.0.
- Application version: 1.0.0-rc.1.

## Verified results

```text
cargo fmt --all -- --check                         passed
cargo clippy --locked --all-targets -- -D warnings passed
cargo test --locked
  library:     695 passed, 0 failed
  binary:      107 passed, 0 failed
  integration:  52 passed, 0 failed
  total:       854 passed, 0 failed
```

The 0.10.0 baseline at `c096c20` had 828 tests. The RC tree has 854: 22 tests
added for this milestone (4 support-report, 3 backup verification, 1 retention
clamp, 1 migration resume, 3 CLI integration, 1 fleet-summary attribution,
1 freshness classification, 1 summary-scale measurement, 1 aggregate
cross-check, 2 backup restore-failure, 2 clock-discontinuity, 1 startup
measurement, 1 disk-full) plus 4 exchange property tests that
landed on `main` during the milestone. The endurance profile is ignored by
default and was run explicitly.

## Known blockers and limitations

- One collector writer, with optional active/passive HA on shared storage.
  There is no quorum, fencing or multi-writer replication.
- Real multi-machine HA acceptance needs an authorized environment.
- Clock quality is a bounded estimate; the offset includes network delay.
- The desktop Infrastructure page is read-only for collector data; the
  authenticated management endpoint handles typed benchmark submission.
- Notification delivery is optional and webhook-only.
- Docker restart counts need inspect (which exposes environment data) and are
  therefore absent.
- The local assistant runtime remains owner-blocked.
- Licensing, production signing and public distribution are owner decisions.
