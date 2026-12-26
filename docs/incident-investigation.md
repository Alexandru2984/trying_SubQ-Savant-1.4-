# Incident investigation

HardwareScope 0.7.0 groups hardware observations into bounded incidents and
exposes them through the Investigation workspace. The model is deliberately
evidence-first: an incident is a grouping, not a causal claim.

## Event model

`src/incident.rs` defines one timeline event shape with:

- deterministic identifier, wall-clock timestamp and optional monotonic time;
- category, severity, component and sensor;
- title key, bounded summary and duration;
- evidence entries with an explicit class;
- resolution state and provenance;
- occurrence count and last-seen time.

Provenance distinguishes live, replayed and synthetic sources. Imported text is
single-line, control-character-free and length-bounded.

## Evidence classes

1. Measured observation.
2. Operating-system or hardware-reported state.
3. Statistical anomaly.
4. Temporal correlation.
5. Plausible hypothesis.
6. Confirmed condition supported by authoritative evidence.
7. Insufficient evidence.

These classes are not probabilities. A confirmed throttle counter, for example,
confirms that the hardware reported throttling; it does not by itself prove the
cause was thermal.

## Deduplication and grouping

Events with the same category, component, sensor and title fingerprint merge
into one entry: the occurrence count increases, evidence is unioned, severity
takes the maximum and the duration extends to the latest observation. Related
events are grouped into an incident when they share a component or category
inside a bounded merge window. Unrelated events start a separate incident.
Events per incident, incidents, evidence per event and diagnoses per incident
are all capped.

Events are ordered by wall-clock time, then monotonic time when available, then
identifier. This avoids letting a clock adjustment reorder an otherwise stable
sequence.

## Timeline filters

The store and SQLite query support time range, component, sensor, minimum
severity, category, provenance source and resolution state. Output is limited.

## Historical correlation

`src/investigation.rs` aligns bounded metric series with a nearest-timestamp
tolerance and searches a bounded lag range. It reports Pearson's r over levels
or first differences, overlap count and limitations. Reported limitations
include short overlap, irregular sampling, missing samples, different units,
autocorrelation and weak effect. Correlation is not causation.

## Diagnoses

`investigate` builds `Diagnosis` records from actual anomalies, incident
evidence, correlations and collector capabilities. Each diagnosis contains:

- supporting evidence identifiers;
- contradicting evidence identifiers when available;
- missing measurements;
- alternative explanations;
- non-destructive verification steps;
- an evidence classification.

Current rule families cover CPU thermal evidence, memory pressure, storage
latency, battery discharge and sensor disappearance. When nothing supports a
stronger classification, an explicit `InsufficientEvidence` diagnosis is
returned.

## Investigation workspace

The GPUI page provides:

- incident list with severity, status, components and event count;
- status filter;
- evidence timeline and diagnosis cards;
- multi-metric chart with shared time axis and interactive hover/zoom/pan;
- deterministic replay controls and speed selection;
- deterministic local assistant;
- acknowledge, resolve, baseline reset, bundle export and bundle import.

Long database work remains on background workers; the page reads bounded state.

## Recorded power and temperature

For the selected incident, the page compares the recorded power and temperature
metrics of two windows: the 10 minutes before the start, and the time from the
start on, for at least 10 minutes and at most one hour. Each row shows both
means, the peak after the start and the number of samples of each window. The
largest changes come first.

- Only recordings are used. Without a recording that covers the time, the panel
  says so. A window without values is shown as "not recorded", never as zero.
- A change happened at the same time as the incident. It is not its cause.
- The values are read once, on a worker thread, when the incident is selected.

An exported bundle contains the energy per measurement domain for the whole
range and the eight power or temperature series that changed most. A long series
keeps the minimum and maximum of each interval.

## Persistence

SQLite schema v7 adds `incidents`, `incident_events`, `incident_diagnoses` and
`metric_aggregates`, plus triggers that maintain the 60 s aggregate resolution
from recording writes. Incidents are saved as they are ingested and restored at
startup. Existing 0.6.0 tables are unchanged. See
[historical-storage.md](historical-storage.md).
