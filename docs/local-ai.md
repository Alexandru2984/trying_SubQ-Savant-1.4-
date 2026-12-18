# Local AI investigation assistant

## Current state

HardwareScope does **not** bundle a language model or connect to a model
service. The 0.6.0 codebase had no AI integration to extend, and 0.7.0 does not
add a network client or a heavyweight inference dependency.

What 0.7.0 provides is a deterministic, evidence-grounded assistant in
`src/assistant.rs`:

- summarizes the selected incident from bounded stored text;
- restates statistical anomalies with their actual baseline, observed value,
  method and score;
- explains only diagnoses that already exist in the incident;
- lists supporting, contradicting and missing evidence;
- surfaces correlation limitations and the explicit "correlation is not
  causation" caveat;
- lists non-destructive verification steps.

Every generated statement carries evidence identifiers. An answer is validated
before display: unknown references, unsupported confirmations, overlong text and
control characters are rejected.

## Structured draft validation

`GroundedDraft` is the seam for a future local model. A draft is a bounded list
of statements, each with text, evidence identifiers and an evidence class. It is
accepted only if:

- every referenced evidence identifier exists;
- a `ConfirmedCondition` statement has evidence;
- statement count and text length are bounded;
- text contains no disallowed control characters.

Imported telemetry text is treated as data. It is never interpreted as an
instruction, and no response is allowed to execute commands or change
configuration.

## What remains unavailable

A real local model runtime, prompt execution, model-specific context limits and
model output quality are not implemented or verified. If a local model is added
later, it must remain optional: collection, anomaly detection, correlation,
history, replay, evidence bundles and reports must continue to work without it
and without internet access.
