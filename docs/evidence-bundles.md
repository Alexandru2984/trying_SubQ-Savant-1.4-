# Evidence bundles

Evidence bundles are portable, offline investigation documents in
`src/evidence.rs`. They are pure data: importing one cannot execute a command or
change system configuration.

## Format

- Identifier: `hardwarescope.evidence-bundle`
- Version: `2` (version 1 remains importable)
- Container: JSON compressed with Zstandard (`.hseb`); plain JSON is accepted
  for inspection.
- Integrity: SHA-256 over canonical payload JSON plus domain-separated SHA-256
  digests for every payload section, a manifest digest and an explicit
  canonicalization identifier.
- Manifest: format/version, creation time, application and schema versions,
  time range, section counts, payload byte length, payload digest and privacy
  summary.
- Payload: optional hardware summary, sensor definitions, metric series,
  timeline events, incidents, anomalies, correlations, diagnoses, collector
  capabilities, limitations and provenance.
- The timeline holds only events that belong to no incident of the bundle. An
  event that occurs twice makes the bundle invalid.

The digests detect accidental corruption or payload tampering, including a
modified, missing or unexpected section. Version 2 hashes each section with a
domain separator, section name, byte length and the canonical JSON bytes. The
manifest digest covers the manifest fields except itself.

This is **not** a signature and does not prove which machine produced the
bundle. An attacker able to rewrite the payload and recompute every digest could
produce a self-consistent bundle. Authentication requires an owner-approved key
and signature scheme.

Version 1 bundles are accepted with their original whole-payload digest check.
New bundles are written as version 2.

## Bounds

- Compressed input: 32 MiB.
- Decompressed/JSON document: 128 MiB, enforced while decompressing.
- Up to 4096 series, 20,000 points per series, 10,000 timeline events, 1000
  incidents, 10,000 anomalies, 10,000 diagnoses, 512 capabilities, 256
  limitations and 1024 provenance entries.
- Free-form text is capped at 4096 characters and control characters are
  rejected on import.

## Import validation

`EvidenceBundle::from_bytes` and `validate` check:

- exact format identifier and supported version;
- bounded compressed and decompressed sizes;
- JSON structure and data types;
- payload digest and byte length against the manifest;
- manifest counts and time range against the payload;
- strictly increasing timestamps in each series;
- finite numeric values when present (gaps stay `None`);
- duplicate series/event/incident/anomaly/diagnosis identifiers;
- diagnosis references that start with `evidence:` exist in the bundle;
- text length and control characters;
- bounded evidence and event counts.

Unknown fields are ignored by serde defaults; unsupported future versions are
rejected. No archive path is followed because the bundle is a single JSON
document, not a path-bearing archive.

## Privacy

Before writing, `BundlePrivacy` applies the same path and network-identifier
redaction used by reports (enabled by default). Inventory can be dropped
explicitly. The manifest records whether redaction happened and which sections
were dropped.

Bundles intentionally do not require usernames, home paths, machine identifiers,
network addresses, command lines, environment variables or credentials. Any
free-form imported text is still treated as untrusted data when displayed.

## Rendering and CLI

```bash
hardwarescope evidence path/to/evidence.hseb
hardwarescope evidence path/to/evidence.hseb --format json
hardwarescope evidence path/to/evidence.hseb --format csv
hardwarescope evidence path/to/evidence.hseb --format html
```

Text, JSON manifest summary, CSV and self-contained HTML renderers are provided.
CSV cells are guarded against formula injection and HTML values are escaped.

The Investigation workspace exports the selected incident to the configured
export directory and imports a bundle through the native file chooser.

## Optional signatures (0.10.0)

Content integrity and signer trust are deliberately separate:

```bash
hardwarescope evidence-sign --file evidence.hseb --key /secure/evidence.key \
  --output evidence-signed.hseb
hardwarescope evidence-verify --file evidence-signed.hseb \
  --trusted-key <hex ed25519 public key>
```

- The signature covers the manifest digest under the domain
  `hardwarescope.evidence.signature.v1`, not the remote-benchmark
  authorization context. Keys are supplied explicitly and are never read from
  benchmark owner configuration.
- Verification reports four distinct states: `absent`, `invalid`,
  `valid_untrusted` and `valid_trusted`. Signer and trusted-key fingerprints are
  shown separately.
- A signature proves key possession over the signed digest. It does not prove
  observation accuracy, evidence completeness or factual correctness.
- Unsigned bundles remain fully supported; the signature field is optional and
  omitted when absent, so existing bundles and their manifest digests are
  unchanged.
