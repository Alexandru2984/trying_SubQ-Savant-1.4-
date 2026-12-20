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
  library:     688 passed, 0 failed
  binary:      106 passed, 0 failed
  integration:  50 passed, 0 failed (1 endurance test ignored by default)
  total:       844 passed, 0 failed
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
