# Privacy and security

## Data collected

HardwareScope reads local hardware and operating-system metadata to display it:

- CPU, GPU, memory, storage, network-interface, battery and firmware inventory
- live utilization, temperature, power, frequency, throughput and process counters
- the user's own settings, favorites and optional recordings

It stores data locally under the XDG configuration directory. Nothing leaves the machine.

## Never collected

- Credentials, SSH/API keys, shell history, environment dumps
- Browser profiles, password managers, personal documents or photos
- Process command lines, process environments or process memory
- MAC addresses, IP addresses, Wi-Fi network names or packet contents
- Hostname, username, machine ID or hardware serial numbers
- Telemetry, analytics or crash reports

Process names and PIDs are shown locally but are not persisted by default.

## Redaction in reports and exports

Reports redact by default:

| Category | Handling |
| --- | --- |
| Personal paths (`/home/...`, `/root/...`, removable media, temporary paths), also inside a sentence | Replaced with `<redacted-path>` |
| IPv4, IPv6 and MAC addresses in free text | Replaced with `<redacted>` |
| Serial numbers, GPU UUIDs, machine IDs, hostnames, usernames | Never collected |
| Command lines | Never collected |
| Metric source paths | Omitted when redaction is enabled |

The user may explicitly disable redaction, in which case the report is their responsibility.

Evidence bundles use the same path and address redaction by default. Their
manifest records whether redaction was applied and whether the inventory
section was dropped. Imported free-form text remains untrusted data.

## Evidence-bundle safety

- A bundle is one bounded JSON document (optionally Zstandard-compressed), not a
  path-bearing archive. No archive entry path is ever opened or extracted.
- Compressed input is capped at 32 MiB and decompression is capped at 128 MiB
  while streaming, before the document is accepted.
- Format/version, counts, text lengths, timestamps, duplicate identifiers,
  evidence references and the SHA-256 payload digest are validated.
- Import only restores data into the investigation store; it cannot execute a
  command, load a library or change settings or hardware state.
- The digest detects corruption or payload tampering but is not a signature and
  does not authenticate the producer.

## Output safety

- Every value placed in HTML is escaped (`& < > " '`), including device-derived strings.
- CSV fields that start with `=`, `+`, `-`, `@`, tab or carriage return are prefixed with `'`
  unless they are valid numbers, preventing spreadsheet formula injection without corrupting
  negative numeric values.
- JSON is produced through `serde_json`.
- Report and export files are written only to user-selected directories through the staging +
  no-clobber publication mechanism; benchmarks use `create_new` and never overwrite existing
  files.
- Directory selection uses the desktop's XDG file-chooser portal through GPUI. Chosen paths are
  stored locally in settings and are omitted from reports.
- CPU vulnerability strings are kernel-provided informational text, not a security certification.
- No report is uploaded automatically.
- Desktop notifications are opt-in and local. They contain only the alert metric
  name, value and unit; no device serials or paths.
- Clipboard access happens only when the user presses a copy action.

## Hardware access safety

- All hardware access is read-only: `/proc`, `/sys`, documented hwmon/DRM/powercap/power-supply
  interfaces and NVML read-only queries.
- No `sudo`, setuid binary, capability, kernel module, udev rule or privileged daemon is
  required or installed.
- Device state writes, fan control, overclocking, MSR access and raw memory access are not
  implemented.
- A suspended NVIDIA GPU is not queried by default.
- SMART queries are read-only (`smartctl -j -H -A -n standby,0` or `nvme smart-log -o json`),
  manual, timeout-bounded and never run self-tests or administrative commands.
- Exactly one process owns a profile through an advisory lock; a second instance opens the
  database read-only and cannot alter a live recording, settings or benchmark history.
- Exports are streamed to a task-owned staging file and published with a rename that never replaces a file;
  cancelled or failed exports leave no final file.

## Threat model and defensive measures

| Risk | Mitigation |
| --- | --- |
| Malformed kernel text | Length checks, field validation, `None` on parse failure, no panics in data paths |
| Untrusted device strings | Sanitization, HTML escaping, CSV guards, bounded lengths |
| Extreme numeric values | Finiteness checks and plausibility ranges per sensor category |
| Cyclic sysfs links | Canonical-path visited set and depth limit in RAPL discovery |
| Disappearing devices/processes | Per-item error isolation, stale-entry cleanup |
| SQL injection | Parameterized rusqlite statements |
| Unsafe output paths | Directory validation, raw-device rejection, `create_new`, inode-checked cleanup, no-clobber publication |
| External tool output | Absolute trusted tool paths, explicit argv, cleared environment, timeout, bounded output, owned-child kill |
| Concurrent recording access | `flock` profile ownership; read-only secondary connections |
| Unbounded resource use | Bounded queues, ring buffers, alert history, benchmark limits, capped statistical windows and replay frames |
| Malformed or oversized evidence bundle | Size caps, bounded decompression, schema/count/text validation, digest check, pure-data import |
| Incident/evidence duplication | Fingerprint merging, bounded incident/event stores and indexed persisted queries |
| Privilege escalation | No elevation path exists in the application |

## Permissions

Some kernel attributes are privileged (for example RAPL `energy_uj` on many systems, some
process I/O counters). HardwareScope reports them as `permission_restricted` and never asks for
elevation or changes permissions.

## Limitations

Passing automated tests does not constitute a complete security audit. HardwareScope is a
local desktop application with a small attack surface, but no formal audit has been performed.
