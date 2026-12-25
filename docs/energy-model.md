# Energy and power measurement model

HardwareScope 1.2.0 development introduces a unified power/energy representation
(`src/energy.rs`). This document records units, domains, quality, counter
semantics and numerical integration.

## Units

| Quantity | Source units | Internal representation |
| --- | --- | --- |
| Power | W, mW, µW | watts (`f64`) |
| Energy | J, mJ, µJ, Wh, mWh | joules (`f64`) |

One watt-hour is exactly 3,600 joules. Unit conversion factors are explicit
methods on `PowerUnit`/`EnergyUnit`; no unit is inferred from a bare number.

## Measurement kinds

- `instantaneous_power`, `average_power`,
- `cumulative_energy_counter`, `interval_energy`,
- `battery_energy_state`, `battery_charge_state`.

Power, energy, charge and battery state are distinct: a charge value (mAh) is
never converted to energy without an observed voltage, and watts are never
treated as watt-hours.

## Domains and aggregation

Domains identify the measurement boundary: CPU package, CPU subdomain, GPU,
battery, storage, platform, external power or unknown, with an optional device
identity.

`aggregation_verdict` refuses:

- overlapping domains (for example CPU package + CPU subdomain, or the same GPU
  twice),
- mixing a platform measurement with component measurements.

An allowed component sum is labelled **partial**: it is not verified
whole-system consumption, and the unmeasured remainder stays unknown.

## Quality and availability

`MeasurementQuality` extends the existing availability states:
`directly_observed`, `reliably_derived`, `estimated`, `unsupported`,
`permission_restricted`, `stale`, `invalid`, `temporarily_unavailable`,
`insufficient_coverage`. `from_availability` never upgrades a state. Only the
first three carry a usable value. An unavailable power value stays `None`,
never `0`.

Provenance records source, interface and optional hardware identity. It is not a
trust or accuracy claim. Uncertainty defaults to `Unknown`.

## Counter semantics

`counter_delta(previous, current, counter_max)`:

- increase → `Delta`,
- decrease with a documented maximum, previous near the top and current near the
  bottom → `Wrapped` with the reconstructed energy,
- any other decrease → `Reset { ambiguous: true }`; the interval is not
  reconstructed,
- missing, negative or non-finite input → `Unavailable`.

A decreasing counter is therefore never automatically a rollover.

## Numerical integration

`integrate_power(samples, max_gap_ms)` uses the trapezoidal rule over adjacent
valid samples:

- intervals longer than `max_gap_ms` are skipped (an unobserved gap is not
  assumed to hold the last value),
- duplicate timestamps keep the last observation,
- non-finite or negative power is skipped and counted,
- out-of-order input is sorted and flagged,
- the result reports energy, covered time, span, coverage percent, segments,
  gaps, skipped intervals, method and limitations.

Integration assumes linear power between adjacent samples. With irregular
sampling this is an approximation, not exact physical energy.

## Energy-domain profiles

`energy_profile::build_energy_profiles` groups persisted measurements by
domain, integrates power with the bounded trapezoidal method, and reports
samples, valid samples, coverage, integrated energy, mean power over covered
time, peak power, sources, quality states and limitations. Aggregation reuses
the overlap verdict: overlapping domains or a platform/component mix produce
no total; an allowed component sum is explicitly **partial**.

## Battery analytics

- `battery_capacity_history` keeps remaining, full-charge and design energy
  separate. It reports earliest/latest full-charge values, observed change and
  the latest full-charge/design ratio, always labelled firmware-reported and
  without a degradation probability.
- `charge_discharge_windows` classifies observed samples into
  charging/discharging/idle/ambiguous windows, splits on gaps larger than the
  configured maximum, and records energy delta, mean power, AC state and
  limitations. A change of external power inside a window is reported.
- `runtime_estimate` returns a conditional estimate only with reported
  remaining energy and at least five stable discharge-power samples. It refuses
  missing energy, too few samples or high variability, and states its
  assumptions; it is never a guaranteed duration. Only the current discharge
  counts: readings since external power was last connected, from at most the
  last 30 minutes, added up over all batteries.

## Known limitations

- Measurements are stored only while a history recording is running, once per
  minute and only for devices whose power metric the recording includes. The
  newest 5,000 per domain are kept, and applying history retention removes the
  older ones too.
- Platform-wide energy is often unavailable; component sums remain partial.
- Counter wrap needs a documented maximum from the source.
- Battery charge-to-energy conversion requires an observed voltage and is not
  implemented.
