# Changelog

All notable changes to HardwareScope are documented here. The project follows
semantic versioning for its own application releases while the persisted
database uses an independent schema version.

## 1.2.0-dev

Development on `development/1.2.0`, created from the verified
`development/1.1.0` baseline. This is a development version, not a release.

### Upgrade notes

- The collector applies `retention_days` and its storage limits. Older telemetry
  is deleted after the upgrade. `fleet.db` migrates to schema version 4.
- `master.key`, `credential.json` and other private files with permissions wider
  than `0600` are refused, and an incomplete PKI directory is an error.
- A benchmark grant is spent before the run starts. A cancelled or failed run
  needs a new grant. `benchmark init-key` does not overwrite an existing key.
- `disk.latency_ms` is the average time of a request, no longer busy time per
  request, so values are higher. Review alert thresholds that use it.
- `enrollment_token_ttl_ms` is the default token lifetime, and the documented
  limits for snapshots, profiles and hypotheses are enforced.
- Identity-conflict flags of the previous detection are reset.
- Mount labels under `/media` and `/run/media` leave the agent redacted.

### Fixed

- Telemetry delivery: a full spool no longer drops the newest batch, a rejected
  batch no longer blocks the queue, and the quarantine is bounded.
- Collector: requests with a wrong signature can no longer lock out a host or
  bypass the rate limit, slow connections are closed, and storage errors are
  reported to the agent instead of being acknowledged.
- Alerts are evaluated per device, survive a restart and follow rule changes.
- Cloned agents are detected without flagging restarted agents.
- A truncated Docker reply and a short SMBIOS record no longer cause a panic.
- NVIDIA telemetry was never shown because NVML and sysfs write PCI addresses
  differently. An idle GPU is no longer kept awake by sampling.
- Thermal throttle counters were never read, and CPU idle residency was wrong.
- Disk transport is detected for USB and SATA, and `/dev/mapper` mounts belong to
  their device.
- Batteries of wireless peripherals are not reported as system batteries.
- Kernel text with invalid UTF-8 and malformed counters no longer hides data.
- Personal paths and addresses are redacted inside text, including IPv6.
- Exports work on filesystems without hard links, such as FAT and exFAT.
- "Export, then delete" could delete a recording that had not been exported when
  another export was running or an export worker was lost.
- Navigation icons were never drawn.
- A webhook notification that failed or was rate limited was lost. It now waits
  and is sent later, also after a restart of the collector.
- `notifications test` reported success when nothing was sent.
- Reading many Docker containers one by one delayed all other telemetry of the
  agent. Up to 16 requests now run side by side, within a time limit.
- Timeline entries and the names of the initial workspaces follow the language.
- Correlations were shown as internal text keys instead of a description.
- The CPU temperature in a thermal correlation was shown as a percentage.
- Security: a manipulated evidence bundle could add a script to the HTML report
  through its firmware discrepancies, and control characters to the text report.
- Exporting an incident as an evidence bundle always failed with "duplicate
  event".
- The fleet page listed enabled collectors as energy capabilities and showed the
  age of any telemetry as the age of energy data. It now shows the newest power
  reading of every source, or why it has none.
- Every start could report "Network errors during traffic" for errors counted
  since the system booted. Only errors since the previous sample count now.
- The hardware summary counted the loopback as a physical interface.
- Interface text that bypassed localization or had no translation. Names of
  built-in workspaces, timeline entries and exported documents stay in English.
- A metric without a value is never marked as available.
- Errors while opening the history, saving incidents or storing heartbeats are
  shown or logged.

### Changed

- Recordings store power and energy measurements once per minute. These feed the
  Energy, Thermal and Battery panels, which had no source of data before.
- File reads are bounded and private files are written atomically
  (`src/file_io.rs`). Webhooks, service checks and Docker share one HTTP client
  (`src/fleet/net.rs`). The history workspaces share one background query
  (`src/app/query.rs`).
- Unused code and translations were removed.

### Added

- Recorded power and temperature around an incident
  (`src/incident_context.rs`): the Investigation page compares the 10 minutes
  before the incident with the time from its start on, and the evidence bundle
  contains the energy per domain and the series that changed most.
- Efficiency analysis (`src/efficiency.rs`): performance per watt, joules per operation, operations per joule and idle baselines with explicit missing prerequisites.
- Energy/thermal evidence rules (`src/energy_diagnosis.rs`): sustained power change, battery capacity change and thermal recovery regression, each with abstention and no defect claim.
- Thermal intelligence (`src/thermal.rs`): robust heating/cooling/plateau trends with sustained-change detection, observed recovery windows, and evidence-qualified throttling indicators that never infer thermal throttling from frequency alone.
- Energy-domain profiles and battery analytics (`src/energy_profile.rs`): per-domain integrated energy/mean/peak with overlap-aware partial aggregation, longitudinal battery capacity history, charge/discharge window segmentation, and conditional runtime estimates with explicit refusals.
- Real read-only power/energy collectors: powercap/RAPL CPU domains (counter maximum preserved), battery power and remaining/full/design energy with exact watt-hour conversion, and per-device GPU power with explicit unavailable states.
- Local history schema v14 (`energy_observations`) with canonical-digest deduplication, bounded listing, revalidated loads and pruning; additive migration from v13.
- Unified power/energy measurement model (`src/energy.rs`): explicit units and
  conversions, measurement domains with overlap-aware aggregation verdicts,
  measurement kinds, quality states extending availability, provenance,
  explicit uncertainty and constructors that never turn an unavailable value
  into zero.
- Cumulative-counter semantics distinguishing a monotonic increase, a
  documented wrap and an ambiguous reset.
- Bounded trapezoidal power integration with gap exclusion, duplicate handling,
  out-of-order detection and explicit coverage/limitation reporting, validated
  against analytic reference results.

## 1.1.0-dev

Development on `development/1.1.0`, created from the verified 1.0.0-rc.1
baseline. The version is a development version, not a release.

### Added

- Interactive live CPU/I-O-wait/memory-pressure chart in the Diagnostics workspace and a component-count history chart over stored configuration snapshots in the Hardware Topology workspace.
- Interactive baseline-vs-current charts in the Behavioral Profiles and Comparison workspaces, using the shared chart-state machinery and a unit-symbol mapping that never rescales unknown units.
- Bounded diagnostic metadata in FirmwareScope exchange documents via the contract's optional-extension mechanism: a `diagnosticContext` payload object (rule id/version, component, interval, category, severity, confidence, candidate summary, evidence counts, limitations; at most 16 findings and 16 abstentions) plus the optional capability `hardwarescope.diagnostics.metadata.v1`. No mandatory schema change.
- Category-specific behavioral profile matrix test covering GPU, memory, storage, battery, thermal and power metrics.
- Three additional evidence-driven rules: CPU frequency reduction (gated on utilization and always stating that frequency alone does not prove throttling), GPU utilization shift (informational), and power consumption increase under the same context. Each declares prerequisites and abstains when they are missing.
- Comparison workspace views for stored benchmark-run pairs (compatibility checked) and derived diagnostic findings, in addition to profile revisions and configuration snapshots.
- Merged diagnostic timeline panel in the Diagnostics workspace: boot event,
  adapted detector events, diagnostic findings and profile revisions rendered
  from in-memory bounded data with certainty labels and search filtering.
- `profile capture|list` CLI: builds and persists behavioral profiles from live
  read-only samples (bounded to 128 metrics per run) and lists stored revisions.
- Real local observation campaign recorded in
  `docs/local-observation-1.1.0-dev.md`.
- System-event adapters for the existing read-only detectors: battery/AC,
  network, filesystem, USB and PCIe-link incident events are converted into
  bounded `SystemEvent`s with preserved summary, evidence and provenance, and
  debounced hotplug batches become device-change events with monotonic batch
  time. No new privilege or remote data is introduced.
- Topology edge provenance: every `TopologyEdge` now carries a certainty (`Observed`/`Inferred`/`Uncertain`), the reporting mechanism and its observation time, and configuration snapshots persist the bounded edge list as `EdgeEvidence` (older documents still parse).
- Explicit “record findings as incident events” action in the Diagnostics evidence panel, inserting derived diagnostic events into the incident store.
- Optional diagnostic section in evidence bundles (`DiagnosticEvidence`):
  bounded findings, abstentions, synthetic evaluation summary and limitations,
  hashed as their own section, validated on import, privacy-sanitized and
  rendered in text/HTML. Pre-existing bundles remain valid.
- Incident conversion for diagnostic findings
  (`IncidentEvent::from_evidence_diagnosis`) with supporting, contradicting and
  missing evidence; insertion stays an explicit caller action.
- Qualitative local diagnostic summary in the read-only fleet host detail,
  derived only from already-authorized data and without a health score.
- Intelligence-layer endurance profile (`tests/intelligence_endurance.rs`,
  ignored by default): 2,000 paced cycles exercising profile build and
  persistence, diagnosis, trends and timeline assembly with measured RSS and
  database growth.
- Native Comparison workspace (`Page::Comparison`, marker `CMP`): profile
  revision comparison with compatibility warnings, median/relative/MAD/coverage
  deltas, an incompatible-only filter, and configuration snapshot diff
  inspection with before/after values and certainty.
- Evidence-based findings panel in the Diagnostics workspace, evaluating the
  bounded diagnosis rules over loaded profile revisions with supporting,
  contradicting and missing evidence counts.
- Bounded read-only system-event model and temporally aligned diagnostic
  timeline (`src/system_events.rs`): deterministic event ids, explicit source
  and synthetic flag, wall-clock rollback compensation with recorded offsets,
  future/missing/monotonic-contradiction marking, and a merged timeline of
  events, findings, profile revisions, configuration changes and benchmark
  markers with explicit `Observed`/`Derived`/`Associated`/`Uncertain` certainty.
- CLI `timeline [--database PATH] [--from MS] [--to MS] [--limit N] [--json]`.
- Deterministic diagnostic scenario evaluation (`src/evaluation.rs`, dataset
  v1): 12 labelled synthetic scenarios with incremental prefix replay and
  event-level precision, recall, true/false positives and negatives, abstention
  and detection latency. Synthetic results are explicitly separate from real
  hardware validation.
- CLI `evaluate [--json]`.
- Native Health Trends workspace (`Page::Trends`, marker `TRD`) over the bounded
  trend query: background loading with cancellation, state/direction filters,
  an interactive median chart, a bounded revision evidence table and
  configuration associations.
- Native Behavioral Profiles workspace (`Page::Profiles`, marker `PRF`): a
  bounded background query with cancellation and stale detection, explicit
  idle/loading/ready/empty/failed states, search/lifecycle/trend filtering, and
  a detail panel with robust statistics, confidence reasons, drift candidate,
  compatibility-checked comparison, limitations and configuration markers.
- Longitudinal behavioral trends (`src/trends.rs`): bounded views over stored
  profile revisions with `Insufficient`/`Stable`/`TemporaryDeviation`/
  `PersistentChange` states, direction and relative change, zero-variance
  limitations, and configuration markers explicitly labelled as temporal
  associations only.
- Benchmark repeatability analysis (`bench_suite::repeatability`):
  coefficient-of-variation assessment (insufficient/stable/moderate/noisy/
  unstable), robust outlier indices and spread, reusing existing variability
  statistics without changing benchmark limits.
- CLI `trend [--database PATH] [--limit N] [--json]`.
- Evidence-driven diagnostic engine (`src/diagnosis.rs`): deterministic v1
  rules for thermal deviation, storage latency increase, memory pressure and
  benchmark throughput regression, with declared prerequisites,
  supporting/contradicting/missing evidence, abstention, candidate explanations
  with alternatives, qualitative confidence and explicit limitations.
- CLI `diagnose [--database PATH] [--json]` over stored profile revisions and
  live read-only observations.
- Versioned behavioral profiles (`src/profile.rs`): context-aware keys
  (component, metric, unit, workload, power), measurement-based workload/power
  classification, nearest-rank robust statistics (median, MAD, IQR, p05/p95,
  EWMA), coverage and missing-data accounting, qualitative confidence with
  explicit reasons, lifecycle states and explicit drift candidates.
- Compatibility-checked profile comparison that refuses different components,
  metrics, units, workload or power contexts.
- Local history schema v13 with `behavioral_profiles` revisions, digest
  deduplication, key+revision uniqueness, bounded queries and pruning;
  additive transactional migration from v12.
- Persistent hardware configuration snapshots (`src/configuration.rs`):
  bounded component identities with stable/session-local scope, attributes
  carrying explicit `Availability` and source, environment attributes,
  capability reports and unavailable-subsystem tracking.
- Deterministic configuration change detection with additions, removals,
  attribute/availability changes, categories (driver, firmware, memory,
  storage, sensor availability, OS environment), before/after evidence and
  `Observed` versus `Uncertain` certainty when a subsystem could not be
  enumerated.
- Local history schema v12 with `configuration_snapshots`, canonical SHA-256
  deduplication, bounded listing, revalidated loads, diff lookup and pruning;
  additive transactional migration from v11.
- CLI `configuration capture|list|show|diff` with text and JSON output.

### Fixed

- Diagnostic drift evaluation compared only the immediately previous revision,
  so a sustained shift stopped being reported after one revision and gradual
  drift could hide below the threshold at every step. The reference is now the
  oldest established baseline (or the latest explicitly confirmed change).

## 1.0.0-rc.1

Release candidate for production readiness. No hardware-access behavior was
broadened; the protocol still has no command, shell, file-transfer or
service-management message.

### Added

- Live-history clock-discontinuity handling: a backward wall-clock jump resets
  the bounded in-memory window and increments an explicit counter instead of
  leaving an unsorted buffer that breaks binary-search consumers. Forward
  suspend/resume gaps are preserved. Deterministic tests cover both.
- `tests/startup_scale.rs`: repeatable startup-cost measurement for settings,
  cold/warm local-history and collector database open/migration, and static
  hardware inventory.
- Deterministic disk-full test: a capped SQLite page count forces the same
  failure as a full filesystem; the batch is rolled back completely and the
  connection remains usable afterwards.
- Consistent UTC timestamp rendering in the firmware, fleet, investigation,
  topology and diagnostics workspaces; raw epoch milliseconds are no longer
  shown to the user.
- Independent aggregate cross-check: trigger-maintained and rebuilt buckets are
  compared with min/max/mean/count/missing/p95 computed directly in Rust.
- Backup restore-failure tests: a missing payload is rejected by inspection,
  dry-run and restore; a failed restore leaves no target and no owned staging.
- Fleet data-freshness classification: the host detail now shows formatted UTC last-seen/last-telemetry times and an explicit `fresh`/`stale`/`no telemetry` age, derived from the loaded snapshot time.
- Diagnostic provenance line now includes the observation source, device (when present), formatted UTC timestamp, evidence kind and rule id.
- `tests/fleet_summary_scale.rs`: reproducible local measurement of `host_summaries` at 100 hosts.
- `hardwarescope doctor [--json] [--profile DIR] [--database FILE]`: a bounded,
  privacy-conscious local support report covering application version, exchange
  contract version, build features, collector-interface availability, settings
  validity, database schema/integrity/session count and known limitations. It
  never spawns tools, reads credentials or prints host-identifying paths.
- `hardwarescope backup inspect|create|restore`: read-only backup verification,
  consistent online backup creation and isolated restoration. `restore
  --dry-run` verifies manifest bounds, payload sizes, SHA-256 hashes, settings
  validity and database integrity without writing anything.
- `backup::inspect_backup` returning the manifest plus the database schema
  version of a verified backup.

### Fixed

- `Storage::apply_retention` used the raw day count while `retention_preview`
  clamped it to at least one day. A zero/bogus window could therefore delete
  every finished session even though the preview showed none. Both now use the
  same clamped window; the fleet database retention is clamped as well.
- Crash recovery marked interrupted sessions with `ended_at_ms =
  started_at_ms`, fabricating a zero-length session. The end time now stays
  unknown (`NULL`).
- Schema migration step v2 ran outside a transaction, unlike every other step.
  All steps are now transactional, and a failed migration provably does not
  advance `user_version` and can resume on the next open.
- Benchmark comparison accepted a negative baseline throughput and reported a
  meaningless relative change. A negative baseline is now treated as invalid
  metadata (`MissingThroughput`), like a negative candidate.

### Changed

- Fleet dashboard summaries use grouped count queries and the already-loaded host row instead of four queries plus a host re-fetch per host. Measured locally: 2.90 ms → 1.51 ms per summary run at 100 hosts (release, 10 runs).
- Version `1.0.0-rc.1`; documentation reconciled with the actual suite and
  milestone state.

## 0.10.0

### Added

- Independent Rust implementation of the FirmwareScope Exchange Contract v1 from the
  immutable contract material at FirmwareScope commit `665fcae`: bounded parsing
  (16 MiB, depth 32, 60,000 nodes, 64 KiB strings), strict UTC timestamps, identifier
  policy, capability negotiation, domain/type separation, duplicate and reference
  integrity, and structured diagnostics.
- Legacy `firmwarescope.lab.hardware-scope-observation.v1` in-memory conversion to a
  virtual laboratory observation with the original SHA-256 preserved.
- Contract golden fixtures with recorded per-file SHA-256 provenance; all 8 valid
  documents accepted and all 6 invalid documents rejected with their documented codes.
- Real FirmwareScope 0.9.0 validator acceptance (offscreen, isolated XDG/HOME) of a real
  HardwareScope platform observation generated from this machine, with identical
  canonical SHA-256 in both implementations.
- Read-only hardware observation export (`exchange export`) for platform inventory,
  exact telemetry window aggregates and bounded benchmark metadata; missing ACPI/SMBIOS
  table bytes and firmware artifact digests are listed as missing, never invented.
- Privacy-preserving export defaults: hostname redacted, no serial numbers, UUIDs, MAC
  addresses or home paths, and explicit missing/redacted field lists.
- CLI `exchange capabilities|export|validate|legacy` workflows.
- Persistent firmware intelligence in the local history database (schema v9): platform/firmware observations from real inventory, imported FirmwareScope documents deduplicated by SHA-256, longitudinal revision history with explicitly uncertain transition intervals, and a neutral local/imported discrepancy matrix. Migration from v8 preserves existing recordings.
- Native GPUI Firmware Intelligence workspace with off-thread read-only queries, request cancellation and loading, empty, failed, stale and ready states, plus platform selection.
- CLI `exchange record|import|history|discrepancies|imports` workflows with an explicit `--database` override.
- Firmware metadata section in portable evidence bundles: observed platform/firmware identity, imported document references (metadata only), revision history and the neutral discrepancy matrix. The section is opt-in and hashed separately, so pre-existing v2 bundles keep validating.
- Firmware context in the Investigation workspace for the selected incident, with explicit source and observation-domain labels and one-hour window boundaries.
- Read-only remote benchmark dashboard in the Infrastructure workspace: per-host request status, expiry, errors, bounded result inspection and an explicit note that submission uses the collector CLI and execution still requires a local-owner grant.
- Comparable benchmark campaign metadata (local history schema v10): bounded steps across local and remote sessions, separate intended and actual configurations, conditions (platform, firmware revision, power, OS, sampling policy), explicit lifecycle states with recorded transitions, and provenance. Comparison reports incomparability reasons instead of attributing performance changes to firmware, and a campaign never authorizes a remote job.
- CLI `campaign list|show|import|compare|delete` workflows.
- Persistent cross-domain investigation hypotheses (local history schema v11): analyst-authored statements with supporting, contradicting and contextual evidence links to incidents, firmware observations, imported FirmwareScope metadata, benchmark results/requests, campaign steps, anomalies, diagnoses and analyst notes. Status is derived conservatively from the links, evidence domains are labelled, and local references resolve to available/missing/unverified instead of being assumed valid.
- Investigation workspace hypotheses panel with an explicit "hypothesis from firmware context" action that records contextual links and never claims causation.
- CLI `hypothesis list|show|add|link|delete` workflows.
- Authenticated collector management endpoint for typed, bounded benchmark submission, cancellation of not-yet-started requests, host/request listing and a capability status. It has its own 0600 bearer token, is loopback by default, is rate limited and never bypasses the agent's local-owner Ed25519 grant. There is no shell, arbitrary job or GPU workload.
- Fleet GPUI benchmark form (workload, duration, thread budget) with background submission/cancellation and result inspection when the management endpoint is configured; the desktop database stays read-only.
- Collector CLI `management init|status` for token-file creation and diagnostics.
- Explicit benchmark lifecycle states (`pending`, `running`, `completed`, `failed`, `rejected`, `cancelled`, `expired`, `interrupted`) in fleet schema v3, with a transactional table migration. The agent writes an in-flight marker before announcing `running` and reports `interrupted` on the next start after a crash. The GPUI shows running/interrupted status and start time; cancellation remains limited to queued requests with no remote process control.
- GPUI state-load performance measurements for 100 fleet hosts and 50 firmware platforms.
- Read-only ACPI/SMBIOS metadata collection for exchange exports: ACPI table signatures, lengths and checksum validity from sysfs (bytes never exported); SMBIOS structure type/name/length and string counts (string contents discarded). Permission-restricted interfaces are reported explicitly. New `exchange export --kind acpi|smbios` documents.
- Real reverse interoperability acceptance: FirmwareScope 0.9.0 was built from the immutable `665fcae` commit in an isolated temporary copy, exported a recorded laboratory experiment result with `interop export`, and HardwareScope validated and imported it with an identical canonical SHA-256. No system packages were installed and the FirmwareScope working tree was untouched.
- Owner grant verification in the Infrastructure workspace when the grant file and owner public key are explicitly configured: each request is labelled valid, missing, invalid signature, file error or not configured. The collector never sees the grant; no grant is created by the GUI.
- Documented multi-machine HA acceptance runbook with explicit topology, shared-storage locking requirements, failover procedure, evidence to collect and what a pass would not prove.
- Firmware-aware deterministic assistant questions: reported firmware revisions overlapping an incident and imported FirmwareScope metadata/hypotheses. Local observations are classified as source-reported, imported documents as not independently verified; imported text remains data, never instructions.
- Exchange canonical JSON profile `firmwarescope.exchange.canonical-json.v1`: exact integer tokens, shortest round-trip binary64 with fixed/scientific thresholds, UTF-8 key ordering, and rejection of overflow/underflow numeric tokens. 80/80 shared canonical vectors and 32/32 shared document cases pass against the rc.3 conformance material (FirmwareScope commit `11e605b`, recorded hashes).
- Telemetry export now emits non-empty contract unit labels, unique token metric names and at most 128 metrics (with explicit `--metric` selection), and validates before atomically publishing. The real FirmwareScope validator accepts the corrected export with matching canonical digest.
- Formal legacy virtual-observation conversion with strict required fields, `state=not_recorded`, preserved `payload.legacySource`, deterministic identity and source digests; the converted fixture digest matches the shared expected value.
- Validator parity fixes for duplicate/non-token metric names, collection limits, empty unit strings and unsupported document types.
- Live rc.3 conformance: FirmwareScope 1.0.0-rc.3 was built from the immutable `11e605b` commit in an isolated temp copy and the official shared harness reported 80/80 canonical vectors, 32/32 document cases, `differentialStatus=compatible` and zero C++/Rust mismatches.
- Bounded default telemetry export: when a host exposes more than 128 metrics, the exporter selects 128 deterministically by name, states the selection in the contract's aggregation field and warns on stderr; explicit `--metric` selection remains available.
- Live legacy virtual-observation conversion now mirrors FirmwareScope's rc.3 output exactly, including markers carried in host measurements. Both validators agree on the converted digest `c430b204…48fa20` for a real lab-exported legacy document.
- Distributed benchmark workspace now shows lifecycle progress (queued/expiring, running elapsed vs requested, interrupted runtime), aggregate running/interrupted counts, owner-grant verification counts, and refuses cancellation of running or terminal requests with an explicit reason. Grant status is verified against the owner's configured public key and grant file; the collector still never sees the grant.
- Portable evidence bundles now include analyst hypotheses with their supporting/contradicting/contextual cross-domain links. The hypotheses section is hashed separately and only added when present, so older v2 bundles keep validating.
- Optional Ed25519 evidence signatures over the manifest digest with an explicit trusted public key. Verification distinguishes absent, invalid, valid-untrusted and valid-trusted states plus signer/trusted fingerprints, under a signature domain separate from benchmark authorization. CLI `evidence-sign` and `evidence-verify`.
- Corrupt spool batches are now quarantined (retained for inspection) instead of blocking all later telemetry delivery. The agent records a dropped-batch counter and continues with the next queued batch.
- Honest grant/status labels in the Infrastructure workspace, derived from the observed benchmark lifecycle: the collector never claims to have seen the owner signature or key.

## 0.9.0

### Added

- Optional distributed infrastructure monitoring: a headless `hardwarescope-agent`,
  a self-hosted `hardwarescope-collector` and a read-only GPUI Infrastructure workspace.
  Standalone desktop use remains the default.
- Stable agent-generated host identity independent of IP address, hostname and hardware
  serial number, with short-lived single-use enrollment tokens hashed at rest, key
  generations, credential rotation, revocation, disable and confirmed host removal.
- TLS transport using rustls with a collector-generated CA and strict server certificate
  verification, plus per-host HMAC-SHA256 request authentication, anti-replay nonces,
  bounded frames, timeouts and per-host rate limiting. No plaintext fallback exists.
- Versioned telemetry protocol (version 1) for enrollment, inventory, metric batches,
  hardware events, anomalies, collector health, heartbeats and agent status, with
  deterministic field validation and duplicate suppression by batch id.
- Bounded persistent offline spool with atomic writes, count/byte/age limits, explicit loss
  records, exponential backoff with jitter and duplicate-safe retries.
- Multi-host SQLite collector storage (fleet schema 1) with strict per-host isolation,
  source and ingestion timestamps, heartbeats, agent self-observability, containers,
  services, service checks, alert rules/events, maintenance windows and retention.
  It is a separate database from the desktop's local history.
- Explicit host availability states (online, delayed, temporarily disconnected,
  unreachable, unknown, disabled, revoked) that never equate an unreachable agent with a
  powered-off machine.
- Read-only Docker container monitoring through documented GET endpoints only, with no
  environment, mount, secret or log access and no container control.
- Opt-in read-only systemd unit monitoring for explicitly selected units, with bounded
  output, timeouts and no service management operations.
- Explicitly configured HTTP/HTTPS/TCP service health checks with no scanning, no
  redirects, bounded responses and no stored response bodies.
- Deterministic fleet alerting with host/group/all scopes, minimum duration, hysteresis,
  cooldown, deduplication, acknowledgment, silencing and maintenance windows. Each alert
  records the evidence that fired it.
- Evidence-based cross-host correlation that labels direct observation, same-host
  correlation, cross-host temporal correlation, user-defined dependency, supported
  hypothesis and insufficient evidence, and keeps supporting and contradictory
  observations separate.
- Capacity reports for sustained saturation, growing filesystems, repeated memory
  pressure, highly variable workloads, underutilization and recurring instability, with
  explicit limitations for short or missing history.
- Portable multi-host evidence bundles with section hashes, a manifest digest, explicit
  missing intervals and an integrity-is-not-authentication statement; imports are
  validated as untrusted data.
- Collector and agent CLI workflows for initialization, validation, enrollment, running,
  host administration, health, storage integrity, queries, alert administration, evidence
  export/verification and capacity reports, with JSON output where useful.
- Example agent/collector configurations and least-privilege systemd units under `deploy/`.
- Documentation for distributed architecture, the telemetry protocol, the threat model,
  deployment, Docker/systemd monitoring, service health, alerting and evidence bundles.
- Per-host remote investigation in the Infrastructure workspace: metric selection, interactive
  chart, anomaly list, alert/event timeline with comparison anchoring, exact
  before/during/after statistics, bounded step replay and verified evidence export, always
  labelled with the source host id.
- Optional bounded webhook notification delivery with explicit opt-in configuration, HTTPS
  (or loopback HTTP) enforcement, 0600 secret files, deduplication, rate limiting, bounded
  retries, recorded delivery status and a test command. Disabled by default.
- Agent self-measurement test for collection time and RSS, and a transmitted-byte counter
  asserted in the multi-host integration test.
- Active/passive collector high availability on shared storage: an exclusive `flock`
  lease (authoritative), informational lease metadata, a standby that does not bind the
  port until it acquires leadership, and failover that preserves the shared database and
  agent delivery. Documented locking and fencing limits; no quorum.
- Local-owner-authorized remote benchmarks: the collector queues typed, bounded jobs; the
  agent runs one only with an Ed25519 grant signed by a key held on the monitored host,
  re-enforces local duration/thread/storage/workload limits, records used nonces and
  submits a bounded result. There is no shell or service-management channel.
- Collector schema v2 for benchmark requests, migrated transactionally from v1.
- Clock quality negotiation: the agent reports OS clock discipline and the observed
  collector/agent offset in heartbeats; the collector stores it as bounded samples and
  correlation downgrades findings when time quality is insufficient.
- Cross-host correlation findings are surfaced in the Fleet investigation page with their
  evidence class, participating hosts, supporting/contradicting observations and clock quality.
- Timed remote replay driven by the stored sample timestamps, in addition to step replay.

### Changed

- GPUI and gpui_platform are optional behind the default `desktop` feature so headless
  agent and collector builds compile no rendering stack.
- Added rustls, rustls-native-certs, rcgen, hmac and subtle for established TLS and
  authentication primitives.

## 0.8.0

### Added

- Unified hardware topology graph for CPU packages, cores, logical processors,
  NUMA nodes, caches, memory modules, PCI/PCIe devices, USB topology, GPUs,
  storage controllers/devices, network adapters, batteries, power supplies and
  sensor chips. Relationships are included only when the operating system
  reports them.
- Explicit hardware capability matrix with supported, unavailable, unsupported,
  permission-restricted, stale and not-detected states.
- hwmon temperature `max`/`critical` limits collected as kernel-reported sensor
  limits linked to stable sensor ids, shown in Topology and Health.
- Battery chemistry from `power_supply/technology`, preserved verbatim as an
  optional value in Topology and Health evidence.
- NVML availability from the GPU collector exposed as the `gpu.nvml` capability
  and GPU health evidence instead of being hidden in free text.
- EDAC memory-controller/DIMM ECC counters, capability reporting and health
  evidence. Corrected and uncorrected errors are never summed across
  overlapping controller/DIMM domains.
- CPU capability reporting for energy-performance preference/choices and
  separate advertised, configured, base and available frequency limits.
- GPU encoder/decoder engine utilization from NVML where reported, with
  explicit unsupported/not-sampled states for DRM/hwmon adapters and missing
  engines. Integrated into GPU metrics, health evidence and topology capability.
- Deterministic network-interface state-change events (appearance,
  disappearance, link state, negotiated speed and MTU) from inventory refreshes,
  integrated into the incident timeline and hardware health evidence.
- Hardware-reported NVML GPU throttle reasons with unknown-bit preservation,
  explicit unsupported states for DRM/hwmon adapters, and Topology/Health/Metrics
  integration. Throttle reasons are evidence, not automatic causal diagnosis.
- Deterministic USB appearance, disappearance, negotiated-speed and driver-change
  events from inventory refreshes, integrated into the incident timeline; a USB
  health component reports inventory, hubs, missing speeds/drivers and explicit
  unsupported state.
- Filesystem capacity and mount-state health from existing inventory, with
  deterministic mount appearance/disappearance, filesystem-type and capacity-state
  events. Storage health reports per-filesystem byte and inode usage; personal
  paths are redacted and duplicate mount rows are never summed.
- NUMA distance matrices and CPU lists from sysfs, linked into the topology tree
  and health evidence. Node meminfo parsing now accepts the kernel's
  `Node N MemTotal` form as well as plain `MemTotal`.
- Deterministic battery charge/discharge, AC-transition and appearance/
  disappearance events with power-state context in the incident timeline.
  Battery health records status, AC state and estimated remaining time; capacity
  drift alone does not create events.
- NVML GPU power limits (enforced/configured/default/min/max) and thermal
  thresholds (slowdown/shutdown/GPU max/memory max) with explicit unsupported
  states for DRM/hwmon adapters and integration into metrics, health and
  topology capability reporting. These are vendor-reported values, not
  HardwareScope recommendations.
- Network-interface utilization from negotiated sysfs link speed and derived
  throughput. The busiest direction is used so full-duplex traffic is not added
  together. Missing speed remains unsupported rather than zero; high
  utilization is a capacity indicator, not a fault.
- SMBIOS memory-module bank locator and part number, alongside slot, type,
  rated/configured speed and manufacturer. Serial numbers and asset tags remain
  unretained; the inventory is surfaced in Topology and Health evidence.
- PCIe AER correctable, non-fatal and fatal error counters with bounded parsing,
  explicit unsupported/permission states, Topology details/capability and a
  non-predictive PCIe Health component.
- PCIe link width/speed change events with degraded-link evidence. Dynamic link
  changes are explicitly treated as possible power management, not proof of a
  fault.
- NVML GPU ECC mode and corrected/uncorrected volatile/aggregate counters plus
  pending retired pages, with explicit unsupported states for DRM/hwmon and
  integration into metrics, health and topology capability reporting.
- Read-only thermal cooling-device state (`type`, `max_state`, `cur_state`) with
  bounded utilization metrics, Topology nodes/capability and CPU Health
  evidence. No fan curve or thermal policy is written.
- Investigation incident cards are keyboard-focusable with button roles,
  accessible labels and Enter/Space activation; a GPUI interaction test drives
  activation through the card focus handle.
- Benchmark telemetry before/during/after windows are now rendered in the
  Investigation workspace with exact statistics and three synchronized charts.
  A benchmark result card opens the workflow when a telemetry link exists; a
  GPUI test verifies the rendered window charts.
- Per-swap-area inventory from `/proc/swaps` (partition, file, zram, size, used,
  priority) with Topology nodes, a `memory.swap` capability and Health evidence.
  Device rows are kept separate from aggregate swap counters; paths are redacted
  in shared text.
- Topology workspace with search, kind filters, expandable tree, component
  details, related sensors and bounded JSON export.
- Evidence-based hardware health profiles for CPU, GPU, memory, storage,
  battery, network, sensors and collectors. Each item records measured,
  derived, estimated or hardware-reported provenance, missing measurements and
  limitations; no composite score or failure prediction is produced.
- Longitudinal health profile persistence (SQLite schema v8), a GUI history
  browser with A/B selection, and conservative before/after comparison.
- Benchmark environment capture and structured telemetry-window links.
- Comparative performance reports with compatibility checks, environment
  differences, exact telemetry window statistics and text/CSV/HTML/JSON output.
- Benchmark results can be opened directly in the Investigation workspace when
  linked telemetry exists.
- Exact nearest-rank percentile queries from retained raw samples for one
  aggregate bucket, alongside bounded rebuild p95 and continuously maintained
  min/max/mean.
- Evidence bundle format version 2: domain-separated per-section SHA-256 hashes,
  manifest hash and canonicalization identifier. Version 1 bundles remain
  importable.

### Changed

- SQLite schema is version 8. The 60 s aggregate resolution remains continuous;
  health profiles and benchmark telemetry links are persisted additively.
- Navigation now includes a Topology workspace.
- Benchmark results carry full-run boundaries, environment metadata and an
  optional telemetry link while remaining backward-compatible with older JSON.

### Security and privacy

- Evidence integrity now detects modified, missing and unexpected sections as
  well as whole-payload changes. Hashes still provide integrity, not
  authentication or proof of origin.
- Imported bundles remain bounded pure data and cannot execute commands.
- Topology and health exports omit serial numbers, hostnames and credentials.

### Known limitations

- The 60 s aggregates maintain exact min/max/mean/counts but not p95. Exact p95
  requires a rebuild or a per-bucket raw-sample query.
- Section hashes are not signatures; signing needs an owner-approved key model.
- Health profiles summarize available evidence and do not predict failure.
- No local language-model runtime is bundled.
- Screen-reader output, real IME behavior and the `MinimizeToTray` window call
  remain GPUI/platform blockers.

## 0.7.0

### Added

- Bounded statistical anomaly detection with rolling mean, variance, standard
  deviation, exponential moving average, median, median absolute deviation,
  robust z-scores, percentile baselines, abrupt-change and trend detection.
- Hysteresis, minimum duration, cooldown, recovery, per-metric profiles and
  explicit handling of missing, stale, invalid, duplicate, out-of-order and
  counter-reset samples.
- Operating-context baselines for power source, workload class, thermal state
  and startup/suspend-resume, with deterministic context keys.
- Unified incident timeline with evidence classes, provenance, conservative
  deduplication/grouping, severity and resolution filters, and bounded storage.
- Historical telemetry correlation with bounded lag search and explicit
  non-causal limitations.
- Evidence-linked investigation diagnoses for thermal, memory, storage,
  battery and sensor-disappearance scenarios.
- SQLite schema v7: incidents, incident events, diagnoses and multi-resolution
  metric aggregates, plus triggers that continuously maintain the 60 s
  resolution from recording writes. Existing 0.6.0 databases migrate additively.
- Background aggregate rebuilding from the History workspace, preserving
  minimum, maximum, mean, sample/missing counts and a bounded p95.
- Investigation workspace with incident list, synchronized multi-metric chart
  cursors, timeline, evidence, diagnoses, acknowledge/resolve actions, replay
  controls, assistant, and evidence-bundle export/import.
- Portable evidence bundles: versioned JSON compressed with Zstandard,
  SHA-256 payload integrity, privacy redaction, bounded import validation and
  text/JSON/CSV/HTML rendering.
- Deterministic replay with seeking, speed control, pause/resume, event
  navigation, anomaly re-running, detection-configuration comparison and
  labelled synthetic regression scenarios.
- Deterministic evidence-grounded local assistant, structured draft validation
  and an optional user-supplied local command adapter. No model or inference
  runtime is bundled or downloaded.
- CLI commands `replay` and `evidence`.
- Anomaly sensitivity setting and manual baseline reset.

### Changed

- The application version is 0.7.0 and the SQLite schema version is 6.
- The navigation workspace now has 17 sections, including Investigation.
- Notification and sidebar settings now dispatch to their actual actions.

### Security and privacy

- Evidence bundles redact personal paths and network identifiers by default.
- Imported bundles are treated as untrusted data and cannot execute commands
  or change configuration.
- No telemetry, accounts, cloud services or network access were added.

### Known limitations

- Anomaly profiles are statistical heuristics, not manufacturer limits.
- Correlations are temporal associations, not causal findings.
- No local language model is bundled; the assistant is deterministic.
- Evidence-bundle hashes detect corruption/tampering but are not signatures.
- The 60 s aggregate resolution is continuous; exact p95 and other resolutions
  still require an explicit rebuild.
- Windows, macOS and FreeBSD collectors remain unimplemented.
