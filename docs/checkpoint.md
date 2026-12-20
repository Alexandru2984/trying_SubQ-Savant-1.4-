# Checkpoint

## Milestone

HardwareScope **1.0.0-rc.1** (production readiness and reliability engineering).
Baseline: verified 0.10.0 at `c096c20` (828 tests: 679 library, 106 binary,
43 integration).

## Completed work

| Area | Change | Files |
| --- | --- | --- |
| Support diagnostics | Bounded local support report (version, build features, collector interfaces, settings validity, database integrity/schema/sessions, known limitations) as text or JSON | `src/doctor.rs`, `src/cli.rs`, `src/lib.rs` |
| Collector inventory | One shared collector-interface list for `collectors` and `doctor` | `src/doctor.rs` |
| Backup workflow | Read-only `inspect_backup`/`verify_restore` and CLI `backup inspect/create/restore --dry-run` | `src/backup.rs`, `src/cli.rs` |
| Fleet summary performance | Grouped count queries and the loaded host row replace per-host queries; measured 2.90 ms → 1.51 ms at 100 hosts | `src/fleet/storage.rs`, `tests/fleet_summary_scale.rs` |
| Fleet observability | Formatted UTC last-seen/last-telemetry and explicit fresh/stale/no-telemetry age in the host detail | `src/app/fleet.rs`, `src/ui/pages/fleet.rs` |
| Diagnostics provenance | Observation line includes source, device, formatted UTC time, evidence kind and rule id | `src/ui/pages/diagnostics.rs` |
| Benchmark comparison | A negative baseline throughput is invalid metadata, not a comparable run | `src/bench_suite.rs` |
| GPUI timestamp consistency | Firmware, fleet, investigation, topology and diagnostics views show formatted UTC instead of raw epoch milliseconds | `src/ui/pages/*.rs`, `src/app/gpui_tests.rs` |
| Aggregate correctness | Trigger-maintained and rebuilt buckets cross-checked against an independent Rust computation | `src/storage.rs` |
| Interrupted backup/restore | Missing payload rejected by inspect/dry-run/restore; failed restore publishes nothing and cleans staging | `src/backup.rs` |
| Clock discontinuities | Backward jump resets the bounded live window and is counted; forward suspend gap preserved; ordering invariant and binary-search consumer tested | `src/history.rs` |
| Startup measurement | Cold/warm history and fleet database open plus inventory timings, printed with generous bounds | `tests/startup_scale.rs` |
| Disk-full handling | Capped SQLite page count forces the full-disk error; the batch rolls back and the connection recovers | `src/storage.rs` |
| Retention safety | `apply_retention` clamps to at least one day, matching `retention_preview`; a zero window can no longer delete everything | `src/storage.rs`, `src/fleet/storage.rs` |
| Crash recovery | Interrupted sessions keep an unknown end time instead of fabricating `started_at_ms` | `src/storage.rs` |
| Migration atomicity | Schema step v2 is transactional like every other step; failure does not advance `user_version` and resumes | `src/storage.rs` |
| Endurance profile | Bounded, ignored-by-default paced recording/query profile | `tests/endurance.rs` |
| Version | `1.0.0-rc.1` in `Cargo.toml` and `Cargo.lock` | `Cargo.toml`, `Cargo.lock` |

## Tests executed (final tree)

```text
cargo fmt --all -- --check                              passed
cargo clippy --locked --all-targets -- -D warnings      passed
cargo test --locked
  library:     695 passed, 0 failed
  binary:      107 passed, 0 failed
  integration:  52 passed, 0 failed (1 endurance test ignored by default)
  total:       854 passed, 0 failed
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --locked passed
cargo check --locked --no-default-features \
  --bin hardwarescope-agent --bin hardwarescope-collector passed (no GPUI)
cargo build --release --locked --no-default-features \
  --bin hardwarescope-agent --bin hardwarescope-collector   passed
cargo build --release --locked --bin hardwarescope           passed
cargo package --locked                                      passed
endurance profile (explicit --ignored --nocapture)           passed
```

FirmwareScope contract: 80/80 canonical vectors and 32/32 document cases.

## Remaining local tasks

None. The RC archive is under `dist/` with a SHA-256 file.

## External blockers (recorded, not retried)

- Real multi-machine HA deployment.
- Privileged ACPI/SMBIOS collection.
- Physical desktop/accessibility acceptance.
- Licensing, production signing and public distribution.
- FirmwareScope acceptance-script update (external repository).

## Next step

Owner review and acceptance; promote to 1.0.0 only after owner approval.
See `docs/release-readiness-1.0.0-rc.1.md`.
