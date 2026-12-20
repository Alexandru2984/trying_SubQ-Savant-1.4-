# FirmwareScope acceptance handoff

Status: **external acceptance pending**. This document records a known
expectation mismatch for the independently maintained FirmwareScope project.
It is not a HardwareScope failure and was not fixed by modifying the external
repository.

## Artifacts and versions

| Side | Artifact | Version |
| --- | --- | --- |
| FirmwareScope contract material | Immutable commit `665fcae` (contract documents, schema and interop fixtures) | FirmwareScope 0.9.0 |
| HardwareScope | This repository at `1.0.0-rc.1` | 1.0.0-rc.1 |
| Contract | `firmwarescope.hardwarescope.exchange.v1` | v1.0 |

The FirmwareScope repository was **not** available in this environment during
the 1.0.0-rc.1 qualification, so its acceptance script could not be inspected or
executed again. The statement below is therefore a handoff based on the
previously recorded observation, not a new external run.

## The obsolete expectation

The historical FirmwareScope acceptance script reportedly expects a
HardwareScope **telemetry** exchange document to be **invalid**.

That expectation predates the correction of the HardwareScope telemetry
exporter. At that time HardwareScope emitted telemetry that did not satisfy the
shared contract. The current exporter emits contract-valid telemetry:

- metric names follow the contract identifier policy;
- units are non-empty and from the documented unit vocabulary;
- duplicate metric names are rejected;
- the metric count stays within the contract bound;
- missing values are represented as missing, never as fabricated numeric zero.

Reintroducing the old invalid output merely to satisfy the historical
assertion would corrupt a real interoperability contract, so it was not done.

## Current HardwareScope verification

Executed locally in this repository:

```text
cargo test --locked --test firmwarescope_contract
  test result: ok. 9 passed; 0 failed
cargo test --locked --test firmwarescope_rc3_conformance
  test result: ok. 3 passed; 0 failed
```

Shared contract material counts, read from the fixtures:

```text
canonical JSON vectors: 80
exchange document cases: 32
```

Result: **80/80 canonical vectors and 32/32 document cases conform**, with zero
canonicalization mismatches in this Rust implementation.

The document cases include both valid telemetry (minimal and unit coverage) and
invalid telemetry (bad metric name, empty unit, duplicate metric name, too many
metrics). HardwareScope's current telemetry output is on the valid side.

## What the external project needs to change

The FirmwareScope acceptance script should assert **valid** for a current
HardwareScope telemetry document, or better, validate it with the authoritative
C++ validator instead of asserting a fixed verdict. The exact edit belongs to
the FirmwareScope maintainers.

Required external update (pending):

1. Replace the "telemetry must be invalid" expectation with the contract
   validator's result.
2. Re-run the script against a HardwareScope 1.0.0-rc.1 telemetry export.
3. Record the FirmwareScope commit and the HardwareScope document SHA-256.

## What this does not claim

- It does not claim the external script passes today.
- It does not claim a new real C++ validator run in this milestone.
- It does not modify, branch-switch or interfere with the FirmwareScope
  repository.
