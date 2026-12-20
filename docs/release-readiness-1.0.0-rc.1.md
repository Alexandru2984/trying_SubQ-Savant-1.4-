# HardwareScope 1.0.0-rc.1 release readiness

This document separates what was executed locally from what still requires the
owner or an external environment. It is the RC handoff, not an acceptance claim
for final 1.0.0.

## 1. Version and Git state

| Item | Value |
| --- | --- |
| Version | `1.0.0-rc.1` (`Cargo.toml`, `Cargo.lock`) |
| Baseline | verified 0.10.0 at `c096c20` |
| Branch | `main` |
| Git state | `main`, clean tree at packaging time; RC commits follow the `c096c20` baseline |
| Toolchain | Rust 1.100.0, edition 2024 |

## 2. Gate classification

### LOCAL ENGINEERING GATES (complete in this RC)

- Baseline audit: clean tree, 828 tests reproduced.
- Version and lockfile consistency.
- Support report (`hardwarescope doctor`).
- Backup inspection and restore dry-run.
- Retention, crash-recovery and migration fixes with regression tests.
- FirmwareScope shared vectors and document cases.
- Formatting, Clippy, full test suite, documentation build, headless builds,
  release build, `cargo package`.
- Local release archive with SHA-256.

### OWNER AND EXTERNAL GATES (pending, not claimed)

- Real multi-machine HA deployment.
- Privileged ACPI/SMBIOS collection.
- Physical desktop, screen-reader, multi-monitor and HiDPI acceptance.
- Licensing.
- Production signing keys.
- Public distribution.
- FirmwareScope acceptance-script update (external repository).
- Promotion from RC to final 1.0.0 (owner approval).

None of these blocked the local RC work.

## 3. Implemented and verified

| Capability | Evidence |
| --- | --- |
| Bounded support report | `src/doctor.rs`; text and JSON; 4 tests for missing, valid, corrupt and future-schema profiles |
| Privacy of the report | It contains no profile path or host identifier; a test asserts the profile path is absent from the JSON |
| Backup verification | `backup::inspect_backup`; manifest bounds, size and SHA-256 per payload, settings validation, database integrity and schema |
| Backup CLI | `backup inspect`, `backup create`, `backup restore [--dry-run]`; 3 end-to-end tests |
| Active-profile protection | Restore refuses the active profile and a non-empty target; test |
| Retention consistency | Preview and deletion both clamp to one day; regression test |
| Crash recovery honesty | Interrupted sessions keep an unknown end time; test |
| Migration atomicity | All schema steps transactional; failed-step and resume test |
| FirmwareScope contract | 80/80 canonical vectors, 32/32 document cases, 9 contract tests, 3 rc3 conformance tests |
| Fleet summary performance | Grouped count queries; measured 2.90 ms → 1.51 ms per run at 100 hosts (`tests/fleet_summary_scale.rs`) |
| Fleet data freshness | UTC last-seen/last-telemetry plus explicit fresh/stale/no-telemetry age; pure-helper test |
| Diagnostic provenance | Source, device, formatted UTC time, evidence kind and rule id in the observation line |
| Timestamp consistency | Firmware, fleet, investigation, topology and diagnostics views render UTC times instead of raw epoch milliseconds |
| Aggregate correctness | Trigger-maintained and rebuilt buckets independently cross-checked (min/max/mean/count/missing/p95) with a 5-bucket fixture |
| Backup failure handling | Missing payload rejected by inspect, dry-run and restore; failed restore leaves no target and no owned staging |
| Temporal consistency | Deterministic tests for a backward clock jump (live window reset and counter) and a forward suspend gap (preserved), plus existing baseline resume/context and anomaly gap/out-of-order tests |
| Startup measurement | Repeatable settings, cold/warm database and inventory timings recorded in `docs/performance-1.0.0-rc.1.md` |
| Disk-full handling | Deterministic capped-page-count test: database error surfaced, whole batch rolled back, connection usable afterwards; export path already has a failing-writer test |

## 4. Implemented with limited verification

- **Clock discontinuities:** timestamps are stored as observed and gaps remain
  gaps; the application does not rewrite history after a wall-clock jump.
  Deterministic synthetic cases cover the live metric window (backward jump
  reset with an explicit counter, forward suspend gap preserved),
  anomaly/baseline invalidation and out-of-order rejection. A full suspend/
  resume on physical hardware was not exercised.
- **Fleet reliability:** real-TLS loopback integration covers enrollment,
  rejection, isolation, duplicates, revocation, restart and spooling. This is
  local simulation, not multi-machine HA.
- **GPUI accessibility:** semantic labels and keyboard activation are tested in
  `TestAppContext`; screen-reader, physical HiDPI and multi-monitor behavior were
  not verified.
- **Performance:** measured on one development machine only (see
  `docs/performance-1.0.0-rc.1.md`).

## 5. Not implemented / intentionally unsupported

- No remote command execution, shell, file transfer, service management or
  unattended deployment in the agent protocol.
- No multi-writer collector replication, quorum or fencing.
- No root/setuid/capability helper for hardware access.
- No bundled language-model runtime.
- No email notification channel (generic webhook only).
- No desktop editor for the user-defined fleet dependency graph.

## 6. External acceptance pending

Recorded in `docs/milestone-checklist.md`. They are not retried in this
milestone and are not reasons to withhold the RC.

## 7. Significant defects corrected

1. **Retention could delete everything while the preview showed nothing.**
   `apply_retention` used the raw day count and `retention_preview` clamped it
   to one day. A zero/bogus value deleted every finished session. Both now use
   the same clamped window, in the desktop and fleet databases.
2. **Crash recovery fabricated a zero-length session.** Interrupted sessions
   were stamped with `ended_at_ms = started_at_ms`. The end time now remains
   unknown.
3. **One migration step was not transactional.** Schema step v2 ran as
   independent statements. Every step is now atomic, and a test proves a failed
   migration does not advance `user_version` and resumes on the next open.
4. **Benchmark comparison accepted a negative baseline.** Only the candidate
   was checked for a negative throughput, so an invalid baseline produced a
   meaningless relative change. Both sides are now validated.

## 8. Architecture improvements

- The collector-interface inventory is defined once in `doctor` and reused by
  the `collectors` command, removing duplicated lists.
- Backup verification is a library operation (`inspect_backup`) shared by the
  CLI inspection and dry-run paths, rather than being reachable only through a
  destructive restore.
- The support report is a serializable data structure with bounded inputs, so
  it can be tested as pure data and rendered as text or JSON.
- Fleet dashboard summaries no longer issue four count queries and a host
  lookup per host; grouped queries keep the cost proportional to hosts and the
  database's tables, not their product.
- The Fleet host detail distinguishes *contact* (last seen) from *telemetry*
  (last sample) and classifies its age explicitly instead of showing raw
  epoch milliseconds.

No new dependency was added.

## 9. Performance and endurance

See `docs/performance-1.0.0-rc.1.md`. Summary of actually executed work:

- Fleet ingestion at 100 simulated hosts: 276 ms for 100,000 samples,
  4 ms summary/query, 36,335,960 database bytes.
- Fleet dashboard summary alone at 100 hosts: 2.90 ms → **1.51 ms** per run
  after replacing per-host queries with grouped queries (release, 10 runs).
- Agent collection: 21.0 ms per cycle over 20 cycles, +16,384 bytes RSS.
- Bounded endurance: 1,000 paced cycles, 25,000 samples, 10.4 s executed,
  +2,457,600 bytes RSS, 2,183,168 database bytes.

No performance improvement is claimed; the measured paths are unchanged.

## 10. Fault injection

Deterministic, disposable local cases covered by tests:

- Corrupt settings and corrupt database files (support report).
- Future/unsupported schema (read-only rejection).
- Failed migration with unchanged `user_version` and successful resume.
- Interrupted recording via a held SQLite write lock (worker failure is
  reported and the session is marked interrupted).
- Bounded recording-queue overflow with explicit drop counts.
- Tampered, oversized, symlinked and invalid backup payloads; non-empty and
  active-profile restore targets.
- Unauthorized, replayed and oversized fleet requests.

No destructive experiment was run against real telemetry databases.

## 11. Test and CI results

Local suite for this RC: 854 tests (695 library, 107 binary, 52 integration;
the endurance profile is ignored by default and was run explicitly). Exact
command output is recorded in `docs/checkpoint.md` and the final report.

GitHub Actions was not executed in this environment. The previous 0.10.0 CI run
was reported passing; every local equivalent gate was run here. A passing
badge is not claimed for the RC commit until CI actually runs on it.

## 12. Cross-project interoperability

- Fixtures: 80 canonical JSON vectors and 32 exchange document cases.
- Result: 80/80 and 32/32 conform in this Rust implementation.
- The external FirmwareScope acceptance script reportedly still expects
  HardwareScope telemetry to be invalid. That expectation is obsolete; see
  `docs/firmwarescope-handoff.md`. The FirmwareScope repository was not
  modified.

## 13. Package

- Location: `dist/hardwarescope-1.0.0-rc.1-linux-x86_64.tar.gz`
- Integrity: the SHA-256 is published next to the archive as
  `hardwarescope-1.0.0-rc.1-linux-x86_64.tar.gz.sha256`; verify with
  `sha256sum -c`. The archive also contains an inner `SHA256SUMS`.
- Contents: `bin/hardwarescope`, `bin/hardwarescope-agent`,
  `bin/hardwarescope-collector`, `README.md`, `CHANGELOG.md`, `Cargo.lock`,
  `docs/`, `deploy/` examples, `locales/` and `DEPENDENCIES.txt`.
- Extraction verified; all three binaries report `1.0.0-rc.1`; the inner
  checksum file verifies.
- Reproducibility: archive creation is deterministic (two independent tar runs
  were byte-identical). Executable bit-for-bit reproducibility was **not**
  achieved: a rebuild of the same source produced a different binary SHA-256.
  That is reported, not hidden.
- Privacy: the release build uses
  `--remap-path-prefix=/home/micu=/build`; the binary contains zero occurrences
  of the build home path, the dependency inventory contains none, and the
  archive contains no databases, credentials or signing keys.
- Installation, upgrade and rollback: `docs/installation.md` (also inside the
  archive).

## 14. Locally verified capabilities

- Build and test on Linux x86_64 with the pinned toolchain.
- Read-only hardware collection on this machine.
- Support report and backup workflows.
- FirmwareScope contract conformance.
- Headless agent/collector builds without GPUI.

## 15. Remaining limitations

- Single collector writer; HA is active/passive and depends on shared-storage
  POSIX locking.
- Clock quality is an estimate that includes network delay.
- Desktop Infrastructure data is read-only.
- SMART, NVIDIA, Docker and systemd access are optional and permission- or
  configuration-dependent.
- Local AI runtime is owner-blocked.
- Physical display/accessibility acceptance is pending.

## 16. Owner acceptance checklist

1. Review `README.md`, `docs/milestone-checklist.md` and this document.
2. Run the verification commands in `docs/milestone-checklist.md` on an owner
   machine.
3. Launch the desktop application on a physical display and complete the
   manual accessibility/HiDPI checklist.
4. Decide the license, signing and distribution policy.
5. Authorize a multi-machine HA environment if that acceptance is required.
6. Approve or reject promotion to final 1.0.0.

## 17. Recommended subsequent milestone

After owner acceptance: **1.0.0 final** (license and signing decisions,
physical desktop acceptance, optional multi-machine HA validation). Further
feature work should follow the documented limitations rather than adding new
remote capabilities.
