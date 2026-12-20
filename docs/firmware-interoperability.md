# FirmwareScope interoperability

HardwareScope 0.10.0 implements the **FirmwareScope Exchange Contract v1**
independently in Rust. It does not link to, modify or depend on FirmwareScope.

## Exact contract source

| Item | Value |
| --- | --- |
| Source repository | `FirmwareScope` (separate native C++/Qt/QML application) |
| Verified commit | `665fcae` ("Record verified 0.9.0 CI run, package checksum and forensics evidence") |
| Contract prose | `docs/interoperability.md`, `docs/hardware-scope-handoff.md` |
| Schema projection | `schemas/interop/hardwarescope-exchange-v1.schema.json` |
| Authoritative validator | `src/forensics/InteropExchange.cpp` |
| Golden fixtures | `tests/fixtures/interop/` |
| Schema identifier | `firmwarescope.hardwarescope.exchange.v1` |
| Contract version | major `1`, minor `0` |

The repository was inspected **read-only** through `git show 665fcae:<path>`.
Its working tree (which contains unrelated in-progress changes) was never
touched, checked out, cleaned or built.

Adopted material is limited to the schema projection and the 15 interop JSON
fixtures. They live in `tests/fixtures/firmwarescope/` together with
`provenance.json`, which records the source commit and the SHA-256 of every
file. A test verifies those hashes, so the fixtures cannot silently change.

## Supported categories

| Document type | Rust validation | Notes |
| --- | --- | --- |
| `firmware_identity` | Yes | SHA-256, format key, parser version, optional identity labels |
| `platform_inventory` | Yes | Real HardwareScope export source |
| `acpi_observations` | Yes | Signature/length/checksum shape |
| `smbios_observations` | Yes | Structure/string bounds |
| `firmware_revision_observations` | Yes | 1–128 revisions, identity required |
| `telemetry_window` | Yes | Exact aggregates only; no fabricated percentiles |
| `benchmark_metadata` | Yes | Real benchmark summaries |
| `incident_summary` | Yes | Includes the reference `id_mismatch` warning |
| `virtual_laboratory_observation` | Yes | Virtual domains only |
| `evidence_references` | Yes | Duplicate ids and broken relations rejected |
| Legacy `firmwarescope.lab.hardware-scope-observation.v1` | Converted | Converted in memory to `virtual_laboratory_observation` with the original digest preserved |

## Validation

Implemented bounds (all enforced before semantic checks):

- 16 MiB document, JSON depth 32, 60,000 nodes, 64 KiB per string.
- Strict UTC timestamps `YYYY-MM-DDTHH:MM:SS[.1-6 digits]Z` with real calendar
  ranges (including leap years).
- ASCII identifier policy `[A-Za-z0-9._:-]`.
- Major version must be 1; unknown required capabilities reject the whole
  document (no partial import); unknown optional capabilities produce
  `unknown_optional_feature` and are preserved.
- Domain/type compatibility, synthetic provenance cannot claim a physical
  observation, duplicate identifiers, internal evidence references, collection
  sizes, SHA-256 shape and boolean-vs-number distinctions.
- Unknown optional fields are preserved in the parsed document.

Diagnostics are structured (`severity`, stable `code`, bounded `field`,
`message`).

## Hardware observations

`hardwarescope exchange export --kind platform` collects the existing
read-only inventory (platform/board/firmware identity, CPU, memory, PCI
devices, GPUs, storage, network, battery/power capabilities) and adds:

- **ACPI**: table signatures, lengths and checksum validity read from
  `/sys/firmware/acpi/tables`; table bytes are never exported. If the files
  exist but are permission-restricted, that is stated explicitly.
- **SMBIOS**: structure type, stable type name, length and string count parsed
  from `/sys/firmware/dmi/tables/DMI`. String contents (which routinely contain
  serial numbers, UUIDs and asset tags) are discarded, and `redactedFields`
  says so.

Dedicated `exchange export --kind acpi` and `--kind smbios` documents are
produced only when the metadata is actually available; otherwise the command
fails with the availability reason instead of writing an empty document.

## Golden-fixture results

All 8 valid fixtures are accepted, all 6 invalid fixtures are rejected with
their documented code, and the legacy fixture converts and revalidates:

```
valid:   8 accepted
invalid: 6 rejected (unsupported_major_version, invalid_timestamp,
         broken_reference, domain_mismatch, unsupported_feature,
         duplicate_identifier)
legacy:  converted -> virtual_laboratory_observation, revalidated
```

Run with `cargo test --locked --test firmwarescope_contract`.

## Real cross-language acceptance

The verified FirmwareScope 0.9.0 package was available at
`/tmp/opencode/pkg-artifacts09/FirmwareScope-0.9.0-Linux-x86_64.tar.gz`
with SHA-256
`b372ac83d88c029165f6e3992fe8e004b68b31d7c76ae908fc0a6127d686173d`
(independently re-verified). It was extracted into a private temporary
directory and run with isolated `HOME`/`XDG_*` directories and Qt's offscreen
platform.

A **real HardwareScope observation** was generated from this machine with:

```bash
hardwarescope exchange export --kind platform --output /tmp/opencode/hs-platform.json
```

FirmwareScope's own validator accepted it:

```
ok: true
negotiation.compatible: true
diagnostics.count: 0
canonicalSha256: 27b8aa0ba536616b7619403d8e6124703ca1eac8737dd696ffbd2eb1adba949a
```

The `canonicalSha256` is byte-for-byte identical to HardwareScope's own
canonical document digest, so both implementations agree on canonical JSON for
this document.

The same binary was run against all 14 fixture documents. Rust and C++ agree on
every accept/reject outcome and on every error code; the only warnings are the
contract's `unknown_optional_feature` for the fixture's deliberately unknown
optional capability and `id_mismatch` for the incident fixture.

## Real reverse acceptance (FirmwareScope -> HardwareScope)

The verified 0.9.0 distribution package was no longer present after a
workspace restart. Rather than substitute an unverified binary, the exact
immutable commit `665fcae` was exported with `git archive` into a private
temporary directory and built there with the documented `cli-only` preset.
Capstone and Qt declarative development files came from the FirmwareScope
repository's own `.deps` archives, extracted into a temporary prefix; nothing
was installed system-wide and the FirmwareScope working tree was not touched.
The resulting binary reports `FirmwareScope 0.9.0`.

A recorded `firmwarescope.lab.experiment-result.v1` was then exported:

```bash
firmwareScope interop export --experiment experiment-result.json \
  --output firmwarescope-export.json --json
```

The C++ exporter produced a `virtual_laboratory_observation`
(`documentId: lab-exp-cli-synthetic-001`, domain `virtual_runtime_observation`,
producer FirmwareScope 0.9.0) with `canonicalSha256:
b5a3af8f2661524d40e97849b1ee852046855e76e293e665af448cfe452e694c`.

The Rust implementation then validated and imported it:

```
$ hardwarescope exchange validate firmwarescope-export.json --json
valid    True
digest   b5a3af8f2661524d40e97849b1ee852046855e76e293e665af448cfe452e694c
diagnostics []

$ hardwarescope exchange import --file firmwarescope-export.json \
    --database hs-import.sqlite3 --json
{"imported":true,"id":1,"duplicate":false}

$ hardwarescope exchange imports --database hs-import.sqlite3 --json
document_id      lab-exp-cli-synthetic-001
document_type    virtual_laboratory_observation
domain           virtual_runtime_observation
contract         1.0
document_sha256  b5a3af8f… (same digest)
source           FirmwareScope 0.9.0
```

The digest agreement shows both implementations canonicalize this document
identically. The import preserves the source name/version, document id, type,
observation domain, contract version and document hash. Platform firmware
fields are `null` because this virtual-laboratory document carries no
platform identity; the store records `unknown-platform` rather than guessing.

This is real execution of both applications, not synthetic fixture
acceptance. It is not a claim about the signed distribution package, which
remains unavailable in this environment.

## rc.3 conformance and corrected defects

FirmwareScope `1.0.0-rc.3` published a frozen clarification of the exchange
identity profile. Its conformance material was copied read-only from commit
`11e605b` into `tests/fixtures/firmwarescope-rc3/` (36 files with a SHA-256
provenance manifest) and is exercised by
`tests/firmwarescope_rc3_conformance.rs`.

Implemented corrections:

* **Canonical JSON profile** (`firmwarescope.exchange.canonical-json.v1`):
  UTF-8 byte key ordering, compact output, exact integer tokens, shortest
  round-trip binary64 with fixed notation for decimal exponents -5..=15 and
  scientific otherwise, integral floats keeping `.0`, `-0.0` preserved.
  `serde_json` now uses `float_roundtrip`, and a pre-parse scan rejects numbers
  that overflow to infinity or underflow to zero with a non-zero mantissa.
  Result: **80/80 shared canonical vectors pass**, and **32/32 shared document
  cases pass** (validity, document type and canonical digest).
* **Telemetry export**: units are non-empty ASCII contract labels
  (`count`, `load`, `percent`, `celsius`, ...), metric names are unique
  contract tokens (sensor names are normalized with a content-hash suffix),
  and the exporter enforces the 128-metric contract limit with an explicit
  `--metric` selection instead of silently dropping data. The document is
  validated **before** it is written; a failed export no longer publishes an
  invalid file. The corrected 99-metric export was accepted by the real
  FirmwareScope 1.0.0-rc.2 validator with identical canonical digest
  `2117acdc6da09708aca220512ed60fa526c1bfe983242db59d460783d0099b51`.
* **Validator parity**: duplicate metric names, non-token metric names,
  over-limit telemetry/benchmark metrics, empty unit strings and
  unsupported document types now produce the contract's diagnostic codes
  (`duplicate_identifier`, `invalid_identifier`, `collection_too_large`,
  `invalid_string`, `unsupported_document_type`, `invalid_json`).
* **Legacy conversion** follows the formal mapping: strict required
  `exportedAt`, `provenance.experimentId` and `generatedBy.name/version`;
  `state=not_recorded`; the complete original object preserved at
  `payload.legacySource`; deterministic `documentId`;
  `legacySourceSchema`/`legacySourceCanonicalSha256`/`legacySourceRawSha256`
  provenance; curated projections only when present. The converted fixture
  digest now matches the shared expected value
  `952cd360688f6c1e6e8be9bf8a7a9e4fd199e8c0967b7120f73e5166c9b53bfc`.

The historical Qt canonical profile used for FirmwareScope evidence manifests
and signatures is a separate profile and is not claimed here. FirmwareScope's
C++ validator remains authoritative.

### rc.3 shared conformance, executed

FirmwareScope `1.0.0-rc.3` was built from the immutable committed HEAD
`11e605b` in an isolated temporary copy (its working tree was not touched),
using the documented `cli-only` preset and dependency files extracted from the
repository's own `.deps` into a temporary prefix. The binary reports
`FirmwareScope 1.0.0-rc.3`.

The official `tools/run_interop_conformance.py` was run with that binary and
this HardwareScope release binary:

```
canonicalVectors: 80, firmwareScopeFailures: 0
documentCases:    32, firmwareScopeFailures: 0
hardwareScopeAvailable: true
differentialStatus: compatible
externalDifferentialMismatches: []
```

This is a live C++/Rust run: both implementations agree on accept/reject and
canonical digest for every shared vector and document case.

### rc.3 bidirectional acceptance, exact boundary

The official `tools/run_hardwarescope_interop_acceptance.py` was run with the
rc.3 binary, this HardwareScope binary and a recorded laboratory experiment
result. The following steps completed before the script stopped:

| Step | Result |
| --- | --- |
| Live `platform_inventory` export | Both valid, digest equal `f481e47d…96778b`; imported and deduplicated in FirmwareScope; hostname redaction and domain preserved |
| Live `benchmark_metadata` export | Both valid, digest equal `fd52987d…f28aac`; imported and deduplicated |
| FirmwareScope → HardwareScope virtual-lab observation | Both valid, digest equal `700ca6ac…cb34a8`; imported once, duplicate suppressed, domain preserved |
| Baseline fixture parity | 15/15 agree; valid non-legacy digest parity; legacy baseline digest equal |
| Category matrix | All 10 supported categories exercised with digest parity |
| binary64 probe (`525391781.65323925`) | Both valid, digest equal `e8bf0731…afa8c9` |
| Legacy conversion | `documentId` equal; the Rust converted document is now byte-identical to FirmwareScope's `observation convert` output for the live richer document (0 structural differences), both validators agree on digest `c430b204…48fa20` |

The script then aborts on its own assertion that HardwareScope's telemetry
output must be **invalid**. That assertion encodes the pre-fix defect. With
the corrected exporter, both validators accept the produced telemetry with an
identical canonical digest (the run's document: `0f5fa367…eabf57` in both).
The script was not modified, and a complete script pass is therefore **not**
claimed.

After the legacy mapping was aligned with host measurement markers, a live
`lab export` legacy document was converted by both applications: the two
converted documents are structurally identical and both validators report
`c430b204897cfa85f217c9c0bde8cfbe326ae749f6652b2e430b1ebecd48fa20`. The
shared conformance suite still reports `differentialStatus=compatible`. The frozen legacy fixture conversion matches exactly
(`952cd360…53bfc`), while the richer live legacy document still exposes an
optional-projection shape difference that needs a coordinated contract
decision.

## Honest gaps

- The JSON Schema is a projection; the C++ validator is authoritative. This
  Rust port follows the documented rules and the fixture-verified behavior,
  but does not claim to have ported every C++ semantic check.
- No firmware binaries, vendor images, signing keys or NVRAM contents are
  imported or exported. The contract is metadata-only.
- Validation, digests and signatures do not establish factual accuracy.
  Provenance domains are preserved verbatim and never equated.
