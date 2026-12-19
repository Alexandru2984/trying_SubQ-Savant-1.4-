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

## Optional local command adapter

The Investigation assistant can run a user-supplied local executable. No model
or runtime is bundled, downloaded or resolved by HardwareScope. The executable
is selected through the native file chooser and stored in
`Settings.local_inference_command`.

Protocol:

1. HardwareScope writes one bounded JSON `LocalInferenceRequest` to stdin.
2. The executable writes one JSON `GroundedDraft` to stdout.
3. HardwareScope validates the draft against the request's known evidence.

The request contains the question, incident identity/summary/severity/status,
components, bounded diagnoses, anomalies, correlations, limitations and the
sorted known-evidence identifiers. It contains no environment dump, command
line, credentials or network address.

Execution bounds:

- absolute regular executable file only;
- cleared environment with `LC_ALL=C`;
- no shell;
- at most 16 arguments of 256 characters;
- 256 KiB request and 1 MiB captured output;
- 10 s default timeout, clamped to 100 ms..60 s;
- own process group, killed on timeout, cancellation or shutdown;
- no automatic repeated execution.

The adapter cannot prove that a third-party executable performs no network
access. The user is responsible for selecting a trusted local runtime. Output
with unknown evidence references or an unsupported confirmed condition is
rejected before display.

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

## Bundled runtime decision: blocked

HardwareScope does not bundle a model runtime or weights. Adding one requires
an owner decision that this development session cannot make:

- which model family and weights may be redistributed;
- the model license and attribution requirements;
- the runtime and version (for example llama.cpp, Candle or ONNX Runtime);
- quantization, memory footprint and supported CPU/GPU backends;
- whether weights are shipped, installed separately or never downloaded
  automatically;
- privacy terms for prompts and evidence sent to the runtime.

Until those are provided, the `assistant.local_runtime` capability is explicitly
`Unsupported`. The deterministic assistant and the optional user-supplied
command adapter remain fully functional, and no weights are downloaded.

## What remains unavailable

HardwareScope does not ship a model, perform inference itself, manage model
weights or verify model quality. The command adapter is an integration seam for
a runtime the user already owns. Model-specific context limits and output
quality remain the runtime's responsibility; HardwareScope only enforces its
request/output bounds and evidence validation.

All other workflows remain usable without any local executable or internet
access.
