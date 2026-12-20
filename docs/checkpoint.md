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
| Backup workflow | Read-only `inspect_backup` verification and CLI `backup inspect/create/restore --dry-run` | `src/backup.rs`, `src/cli.rs` |
| Retention safety | `apply_retention` now clamps to at least one day, matching `retention_preview`; a zero window can no longer delete everything | `src/storage.rs`, `src/fleet/storage.rs` |
| Crash recovery | Interrupted sessions keep an unknown end time instead of fabricating `started_at_ms` | `src/storage.rs` |
| Migration atomicity | Schema step v2 is transactional like every other step | `src/storage.rs` |
| Version | `1.0.0-rc.1` in `Cargo.toml` and `Cargo.lock` | `Cargo.toml`, `Cargo.lock` |

## Tests executed

```text
cargo fmt --all -- --check                         passed
cargo clippy --locked --all-targets -- -D warnings passed
cargo test --locked --lib                         688 passed, 0 failed
cargo test --locked --bin hardwarescope           106 passed, 0 failed
cargo test --locked --test support_cli              3 passed, 0 failed
cargo test --locked --test firmwarescope_contract   9 passed, 0 failed
cargo test --locked --test firmwarescope_rc3_conformance 3 passed, 0 failed
```

## Remaining local tasks

- Full locked suite, documentation build, headless builds, package build.
- Release archive with SHA-256 in `dist/`.

## External blockers (recorded, not retried)

- Real multi-machine HA deployment.
- Privileged ACPI/SMBIOS collection.
- Physical desktop/accessibility acceptance.
- Licensing, production signing and public distribution.
- FirmwareScope acceptance-script update (external repository).

## Next step

Reconcile milestone documentation, then run the full verification gate and
package `1.0.0-rc.1`.
