# Milestone checklist

Current milestone: **HardwareScope 0.10.0** (Unified Hardware and Firmware Intelligence).
Baseline: verified 0.9.0 at `52581e1` (743 tests).

## Project state

| Item | Value |
| --- | --- |
| Version | `0.10.0` (`Cargo.toml`, `Cargo.lock`) |
| Telemetry protocol | `1` |
| Collector schema | `fleet.db` version `3` |
| Desktop history schema | `11` (v9 firmware intelligence, v10 campaigns, v11 hypotheses; migrations preserve data) |
| Toolchain | Rust 1.100.0, edition 2024 |
| GUI | GPUI 0.3.0 behind the default `desktop` feature |
| Platform | Linux (desktop and headless) |
| Local suite | 820 tests: 675 library, 104 binary, 41 integration; zero failures |
| Lints | `cargo clippy --locked --all-targets -- -D warnings` passed |
| CI | GitHub Actions run `50487685770` passed (Linux build and tests) |

## 0.9.0 gates

| Gate | Status | Evidence | Limitation |
| --- | --- | --- | --- |
| Shared core, no collector duplication | Done | Agent uses `inventory::Sampler`; one Cargo package | None |
| Headless agent without GPUI | Done | `gpui`/`gpui_platform` optional; headless bins built with `--no-default-features` | Desktop feature remains the default |
| Collector service | Done | `src/fleet/collector.rs`, bounded workers, loopback default | Single writer; HA is active/passive |
| Collector high availability | Done with documented limit | Exclusive `flock` lease, standby does not bind until leader, shared database/PKI/master key, failover test `tests/fleet_ha.rs` | Requires shared storage with working POSIX locks; no quorum/fencing; validated locally only |
| Benchmark management API | Done with documented limit | Separate TLS endpoint, 0600 bearer token, typed submit/cancel/list/status, rate and size limits, GPU rejection, `tests/fleet_management.rs`; GPUI form submits/cancels on a worker thread | Cancellation only affects queued requests; the owner grant is still created on the monitored host |
| Remote benchmark authorization | Done with documented limit | Typed bounded jobs, Ed25519 owner grants, local allow-list/limits, nonce replay protection, bounded results, `tests/fleet_benchmark.rs` | CLI-only; owner must access the monitored host |
| FirmwareScope exchange | Done | Golden fixtures, forward C++ validator acceptance and reverse real C++ `interop export` imported by Rust with identical canonical SHA-256 | The signed 0.9.0 package was unavailable; the immutable commit was built in an isolated temp copy |
| Multi-machine deployment validation | Blocked | Requires an authorized multi-machine test environment | Not performed; all validation is local simulation |
| Host identity and enrollment | Done | Stable `h_…` identity, single-use hashed tokens, generations | Clone detection is heuristic |
| Authenticated encrypted transport | Done | rustls TLS + CA verification, HMAC-SHA256, nonce replay cache | No external audit |
| Host revocation and rotation | Done | Revocation increments generation; re-enrollment rotates | Removal is a separate confirmed action |
| Versioned protocol and validation | Done | `docs/telemetry-protocol.md`, field-level validation | Version 1 only |
| Duplicate and out-of-order handling | Done | `batch_id` primary key; source timestamps | None |
| Bounded offline spooling | Done | Count/byte/age limits, atomic files, explicit loss records | Loss records are bounded at 256 |
| Multi-host storage and isolation | Done | Per-host SQL queries, isolation tests | No replication |
| Availability model | Done | Online/delayed/disconnected/unreachable/unknown/disabled/revoked | Unreachable is not a power state |
| Docker monitoring (read-only) | Done | GET-only Unix-socket client; parser tests | Socket is privileged; restart counts unavailable |
| systemd monitoring (read-only) | Done | Opt-in selected units, bounded `systemctl show`, no shell | Uses a subprocess |
| Service health checks | Done | HTTP/HTTPS/TCP, no redirects, bounded body | No arbitrary URL fetching |
| Fleet GPUI workspace | Done | `Page::Fleet`, read-only `fleet.db`, GPUI navigation test | Read-only; no remote replay |
| Remote investigation | Done with documented limit | `Page::Fleet` per-host investigation: metric chart, anomalies, cross-host correlation findings, timeline anchoring, before/during/after exact stats, step and timed replay, verified evidence export; source host id kept explicit | Remote benchmark execution is not implemented |
| Clock quality negotiation | Done | Agent reports OS clock discipline plus collector/agent offset in heartbeats; collector stores it as bounded samples; correlation downgrades tight windows when quality is unknown | Offset includes network delay; no NTP server is queried |
| Cross-host correlation | Done | `src/fleet/correlate.rs` evidence classes, tests, and findings surfaced in the Fleet investigation page | User-defined dependency graph has no desktop editor |
| Configurable alerting | Done | Rules, duration, hysteresis, cooldown, dedup, ack, silence, maintenance | Evidence-based severity only |
| Notification delivery | Done (optional) | Bounded webhook notifier, dedup, rate limit, retries, outbox history, test CLI, disabled by default | One generic webhook channel; no email |
| Multi-host evidence bundles | Done | Section hashes, manifest digest, bounded import, tamper tests | Integrity is not authentication |
| Capacity reports | Done | `src/fleet/report.rs`, explicit limitations | Informational only |
| Local multi-host simulation | Done | `tests/fleet_integration.rs`: real TLS, multiple agents, restart, revocation, duplicates, spool | Simulated hosts on one machine |
| CLI workflows | Done | `tests/fleet_cli.rs` for agent and collector administration | No remote configuration channel |
| Secure configuration/credentials | Done | 0600 key files, placeholder examples, validation | Token can appear in a process list during enrollment |
| Deployment artifacts | Done | `deploy/agent.example.json`, `deploy/collector.example.json`, systemd units, deployment docs | Not installed on any production host |
| Documentation and versioning | Done | README, CHANGELOG, distributed/protocol/security/deployment docs | English only |
| Packaging | Done | `dist/hardwarescope-0.9.0-linux-x86_64.tar.gz` plus SHA-256 file; `cargo package --locked --allow-dirty` verified | No public release authorized |

## Safety invariants

- Agents are read-only and the protocol has no command, shell, file-transfer
  or service-management message.
- The collector never connects back to monitored hosts.
- No root requirement, privilege escalation, setuid helper, capability or
  group change is implemented.
- Docker/systemd access is opt-in; unavailable access is reported, never
  obtained by weakening permissions.
- No production VPS, NGINX, firewall, DNS, Cloudflare, Docker or systemd
  configuration was modified.
- The local AI runtime remains owner-blocked.
- Licensing remains undecided; no public release was published.

## Verification commands

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo check --locked --no-default-features --bin hardwarescope-agent --bin hardwarescope-collector
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps
cargo build --release --locked --no-default-features --bin hardwarescope-agent --bin hardwarescope-collector
cargo build --release --locked --bin hardwarescope
cargo package --locked
```

## Recovery

1. Read `AGENTS.md` and `docs/development-progress.md`.
2. Check `git status`; preserve uncommitted work.
3. Run focused fleet tests, then the full suite.
4. Continue from the checkpoint's active task.
