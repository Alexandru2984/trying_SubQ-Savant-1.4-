# Milestone checklist

Current development: **1.2.0-dev** on `development/1.2.0`. Its phases are in
`docs/milestone-1.2.0.md` and its state is in `docs/checkpoint.md`.

This page records the gates of **HardwareScope 1.0.0-rc.1** (production
readiness and reliability engineering), with the test counts of that release.
Baseline: verified 0.10.0 at `c096c20` (828 tests).

## Project state

| Item | Value |
| --- | --- |
| Version | `1.0.0-rc.1` (`Cargo.toml`, `Cargo.lock`) |
| Telemetry protocol | `1` |
| Collector schema | `fleet.db` version `4` |
| Desktop history schema | `11` (v9 firmware intelligence, v10 campaigns, v11 hypotheses; migrations preserve data) |
| Toolchain | Rust 1.100.0, edition 2024 |
| GUI | GPUI 0.3.0 behind the default `desktop` feature |
| Platform | Linux (desktop and headless) |
| Local suite | 854 tests: 695 library, 107 binary, 52 integration; zero failures |
| Lints | `cargo clippy --locked --all-targets -- -D warnings` passed |
| Release archive | `dist/hardwarescope-1.0.0-rc.1-linux-x86_64.tar.gz` |

"RC" means the locally actionable engineering work is complete and verified;
it does not mean the owner decisions or physical acceptance below were made.

## LOCAL ENGINEERING GATES

| Gate | Status | Evidence | Limitation |
| --- | --- | --- | --- |
| Repository audit and baseline | Done | Clean tree at `c096c20`; 828 baseline tests reproduced | None |
| Version and lockfile | Done | `Cargo.toml`, `Cargo.lock` at `1.0.0-rc.1` | None |
| Support diagnostics | Done | `src/doctor.rs`, `hardwarescope doctor [--json]`; tests for missing/valid/corrupt/future profile | Does not certify hardware |
| Backup inspection/dry-run | Done | `inspect_backup`, CLI `backup inspect/create/restore --dry-run`, `tests/support_cli.rs` | Content integrity is not authenticity |
| Retention safety | Done | Zero-day window clamped consistently in preview and deletion, with regression test | Retention still deletes finished sessions by design |
| Crash recovery semantics | Done | Interrupted sessions keep an unknown end time; regression test | Cannot recover samples never written |
| Migration atomicity and resume | Done | Every schema step is transactional; failed-step and resume test | Only the bundled SQLite is tested |
| Interrupted-write and worker-failure handling | Done | Existing bounded queue, failure reporting and recording tests | No OS-level power-loss simulation |
| Clock/timestamp semantics | Done with documented limit | Source timestamps are stored as observed; gaps stay gaps | Wall-clock jumps are not rewritten; see `docs/historical-storage.md` |
| FirmwareScope contract | Done | 80/80 canonical vectors, 32/32 document cases, 9 contract tests, 3 rc3 conformance tests | External acceptance script is maintained elsewhere |
| Evidence bundles | Done | Bounded import, section hashes, optional signatures with ephemeral test keys | Integrity is not trusted provenance |
| Privacy | Done | Redaction by default; support report omits paths and identifiers | Manual inspection of generated artifacts still recommended |
| Fleet observability | Done | Read-only management/status views; fail-closed authentication tests | Local simulation only |
| Performance baselines | Done | Release `fleet_scale`/`agent_scale` measurements in `docs/performance-1.0.0-rc.1.md` | No physical display frame-time claim |
| Documentation | Done | README, CHANGELOG, milestone docs, release readiness and handoff | English only |
| Packaging | Done | Reproducible local archive plus SHA-256 and verified extraction | Not a signed release |

## OWNER AND EXTERNAL GATES

These are recorded, not claimed as passed, and are not blockers for the RC.

| Gate | Status | Prerequisite |
| --- | --- | --- |
| Real multi-machine HA deployment | External acceptance pending | Authorized multi-machine environment with shared storage and POSIX locking |
| Privileged ACPI/SMBIOS collection | External acceptance pending | Owner decision to grant privileged access; not requested by the application |
| Physical desktop and accessibility acceptance | External acceptance pending | Owner on a real display, including screen reader/HiDPI checks |
| Licensing | External acceptance pending | Owner license selection |
| Production signing keys | External acceptance pending | Owner key management |
| Public distribution | External acceptance pending | Owner release authorization |
| FirmwareScope acceptance-script update | External acceptance pending | Change in the independently maintained FirmwareScope repository; see `docs/firmwarescope-handoff.md` |
| Final 1.0.0 promotion | External acceptance pending | Owner approval after reviewing the RC |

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
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --locked
cargo build --release --locked --no-default-features --bin hardwarescope-agent --bin hardwarescope-collector
cargo build --release --locked --bin hardwarescope
cargo package --locked
```

## Recovery

1. Read `AGENTS.md` and `docs/checkpoint.md`.
2. Check `git status`; preserve uncommitted work.
3. Run focused tests for the affected module, then the full suite.
4. Continue from the checkpoint's next step.
