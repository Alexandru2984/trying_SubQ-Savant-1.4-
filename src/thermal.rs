//! Thermal intelligence over bounded temperature observations.
//!
//! Trends use a robust median of adjacent slopes so a single spike cannot flip
//! the phase. Recovery windows describe observed cooling after a peak.
//! Throttling indicators separate a hardware-reported counter from inferred
//! frequency behavior: a frequency reduction alone is never called thermal
//! throttling.

use serde::{Deserialize, Serialize};

use crate::profile::{ConfidenceLevel, WorkloadContext};

pub const MAX_SAMPLES: usize = 100_000;
pub const MIN_TREND_SAMPLES: usize = 5;
pub const SUSTAINED_SAMPLES: usize = 3;
/// Absolute slope (degrees Celsius per minute) below which a phase is a plateau.
pub const PLATEAU_SLOPE: f64 = 0.5;
/// Temperature drop below which a recovery window counts as settled.
pub const RECOVERY_SETTLED_C: f64 = 0.2;

/// One temperature observation with its workload context.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ThermalSample {
    pub at_ms: u64,
    pub celsius: Option<f64>,
    pub workload: WorkloadContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalPhase {
    Heating,
    Cooling,
    Plateau,
    Insufficient,
}

impl ThermalPhase {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Heating => "heating",
            Self::Cooling => "cooling",
            Self::Plateau => "plateau",
            Self::Insufficient => "insufficient",
        }
    }
}

/// Robust summary of one temperature window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalTrend {
    pub phase: ThermalPhase,
    /// Robust median slope in degrees Celsius per minute.
    pub slope_c_per_min: Option<f64>,
    pub start_c: Option<f64>,
    pub end_c: Option<f64>,
    pub delta_c: Option<f64>,
    pub samples: usize,
    pub valid: usize,
    pub coverage_percent: f64,
    /// Whether at least three consecutive changes agreed with the phase.
    pub sustained: bool,
    pub limitations: Vec<String>,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    Some(if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    })
}

/// Heating, cooling or plateau with sustained-change detection.
pub fn thermal_trend(samples: &[ThermalSample], max_gap_ms: u64) -> ThermalTrend {
    let start = samples.len().saturating_sub(MAX_SAMPLES);
    let bounded = &samples[start..];
    let valid_values: Vec<(u64, f64)> = bounded
        .iter()
        .filter_map(|sample| {
            sample
                .celsius
                .filter(|value| value.is_finite())
                .map(|value| (sample.at_ms, value))
        })
        .collect();
    let samples_len = bounded.len();
    let valid = valid_values.len();
    let coverage_percent = if samples_len == 0 {
        0.0
    } else {
        valid as f64 / samples_len as f64 * 100.0
    };
    let mut limitations = vec![
        "Ambient temperature is not measured".to_string(),
        "A thermal trend is not proof of a cooling-system defect".to_string(),
    ];
    if valid < MIN_TREND_SAMPLES {
        limitations.push("Too few valid temperature observations".to_string());
        return ThermalTrend {
            phase: ThermalPhase::Insufficient,
            slope_c_per_min: None,
            start_c: valid_values.first().map(|(_, value)| *value),
            end_c: valid_values.last().map(|(_, value)| *value),
            delta_c: None,
            samples: samples_len,
            valid,
            coverage_percent,
            sustained: false,
            limitations,
        };
    }
    let mut slopes = Vec::new();
    let mut changes = Vec::new();
    let mut gaps = 0;
    for pair in valid_values.windows(2) {
        let dt = pair[1].0.saturating_sub(pair[0].0);
        if dt == 0 {
            continue;
        }
        if dt > max_gap_ms {
            gaps += 1;
            continue;
        }
        let delta = pair[1].1 - pair[0].1;
        changes.push(delta);
        slopes.push(delta / (dt as f64 / 60_000.0));
    }
    if gaps > 0 {
        limitations.push(format!("{gaps} observation gap(s) were not used"));
    }
    let slope = median(slopes);
    let first = valid_values.first().map(|(_, value)| *value);
    let last = valid_values.last().map(|(_, value)| *value);
    let delta = first.zip(last).map(|(first, last)| last - first);
    let phase = match slope {
        None => ThermalPhase::Insufficient,
        Some(slope) if slope.abs() < PLATEAU_SLOPE => ThermalPhase::Plateau,
        Some(slope) if slope > 0.0 => ThermalPhase::Heating,
        Some(_) => ThermalPhase::Cooling,
    };
    let sign = match phase {
        ThermalPhase::Heating => 1.0,
        ThermalPhase::Cooling => -1.0,
        _ => 0.0,
    };
    let sustained = sign != 0.0
        && changes
            .iter()
            .rev()
            .take(SUSTAINED_SAMPLES)
            .filter(|change| **change * sign > 0.0)
            .count()
            >= SUSTAINED_SAMPLES;
    ThermalTrend {
        phase,
        slope_c_per_min: slope,
        start_c: first,
        end_c: last,
        delta_c: delta,
        samples: samples_len,
        valid,
        coverage_percent,
        sustained,
        limitations,
    }
}

/// One observed cooling episode after a peak.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveryWindow {
    pub start_ms: u64,
    pub end_ms: u64,
    pub peak_c: f64,
    pub end_c: f64,
    pub drop_c: f64,
    pub duration_ms: u64,
    pub samples: usize,
    /// Temperature stopped falling and the window closed.
    pub settled: bool,
    pub limitations: Vec<String>,
}

/// Detect cooling episodes: from a local peak while temperature falls, until
/// it settles, rises again or a gap intervenes.
pub fn recovery_windows(samples: &[ThermalSample], max_gap_ms: u64) -> Vec<RecoveryWindow> {
    let start = samples.len().saturating_sub(MAX_SAMPLES);
    let points: Vec<(u64, f64)> = samples[start..]
        .iter()
        .filter_map(|sample| {
            sample
                .celsius
                .filter(|value| value.is_finite())
                .map(|value| (sample.at_ms, value))
        })
        .collect();
    let mut windows = Vec::new();
    let mut current: Option<(u64, u64, f64, f64, usize)> = None;
    for pair in points.windows(2) {
        let (at, temperature) = pair[0];
        let (next_at, next_temperature) = pair[1];
        if next_at.saturating_sub(at) > max_gap_ms {
            if let Some((start_ms, end_ms, peak, end, count)) = current.take() {
                windows.push(recovery(start_ms, end_ms, peak, end, count, false));
            }
            continue;
        }
        let falling = next_temperature < temperature;
        match &mut current {
            Some((_, end_ms, peak, end_c, count)) if falling => {
                *end_ms = next_at;
                *end_c = next_temperature;
                *peak = peak.max(temperature);
                *count += 1;
            }
            Some(_) => {
                if let Some((start_ms, end_ms, peak, end, count)) = current.take() {
                    windows.push(recovery(start_ms, end_ms, peak, end, count, true));
                }
            }
            None if falling => {
                current = Some((at, next_at, temperature, next_temperature, 2));
            }
            None => {}
        }
    }
    if let Some((start_ms, end_ms, peak, end, count)) = current.take() {
        windows.push(recovery(start_ms, end_ms, peak, end, count, false));
    }
    windows
}

fn recovery(
    start_ms: u64,
    end_ms: u64,
    peak_c: f64,
    end_c: f64,
    samples: usize,
    settled: bool,
) -> RecoveryWindow {
    RecoveryWindow {
        start_ms,
        end_ms,
        peak_c,
        end_c,
        drop_c: peak_c - end_c,
        duration_ms: end_ms.saturating_sub(start_ms),
        samples,
        settled,
        limitations: vec![
            "Ambient temperature is assumed constant but is not measured".to_string(),
            "Fan speed and cooling-device state may not be available".to_string(),
            "A long recovery alone does not confirm a cooling-system failure".to_string(),
        ],
    }
}

/// Evidence-qualified throttling indicators.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThrottleEvidence {
    /// A hardware-reported throttle counter increased.
    pub counter_reported: bool,
    pub frequency_reduced: Option<bool>,
    pub temperature_near_limit: bool,
    pub utilization_high: bool,
    pub confidence: ConfidenceLevel,
    pub explanation: String,
    pub limitations: Vec<String>,
}

/// Combine explicit indicators without inferring thermal throttling from
/// frequency alone.
///
/// `temperature_limit_c` must come from trustworthy component metadata; when
/// absent, no universal threshold is invented.
pub fn throttling_indicators(
    throttle_counter_delta: Option<u64>,
    frequency_ratio: Option<f64>,
    max_temperature_c: Option<f64>,
    temperature_limit_c: Option<f64>,
    utilization_percent: Option<f64>,
) -> ThrottleEvidence {
    let counter_reported = throttle_counter_delta.is_some_and(|delta| delta > 0);
    let frequency_reduced = frequency_ratio
        .filter(|value| value.is_finite())
        .map(|ratio| ratio < 0.9);
    let temperature_near_limit = match (max_temperature_c, temperature_limit_c) {
        (Some(temperature), Some(limit)) if limit.is_finite() => temperature >= limit - 5.0,
        _ => false,
    };
    let utilization_high = utilization_percent.is_some_and(|value| value >= 50.0);
    let mut limitations = vec![
        "Frequency reduction alone does not establish thermal throttling".to_string(),
        "Vendor throttle counters have vendor-specific semantics".to_string(),
    ];
    if temperature_limit_c.is_none() {
        limitations.push("No documented component temperature limit is available".to_string());
    }
    let (confidence, explanation) = if counter_reported {
        (
            ConfidenceLevel::High,
            "A hardware-reported throttle counter increased".to_string(),
        )
    } else if frequency_reduced == Some(true) && temperature_near_limit && utilization_high {
        (
            ConfidenceLevel::Low,
            "Frequency is reduced while near a documented temperature limit under load; thermal throttling is a candidate, not established".to_string(),
        )
    } else if frequency_reduced == Some(true) {
        (
            ConfidenceLevel::Low,
            "Frequency is reduced, but temperature/limit/utilization evidence is insufficient to attribute it".to_string(),
        )
    } else {
        (
            ConfidenceLevel::Insufficient,
            "No supported throttling indicator is present".to_string(),
        )
    };
    ThrottleEvidence {
        counter_reported,
        frequency_reduced,
        temperature_near_limit,
        utilization_high,
        confidence,
        explanation,
        limitations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(values: &[Option<f64>]) -> Vec<ThermalSample> {
        values
            .iter()
            .enumerate()
            .map(|(index, value)| ThermalSample {
                at_ms: index as u64 * 10_000,
                celsius: *value,
                workload: WorkloadContext::CpuHeavy,
            })
            .collect()
    }

    #[test]
    fn heating_and_cooling_trends_are_robust_to_a_spike() {
        let heating = thermal_trend(
            &samples(&[Some(50.0), Some(52.0), Some(54.0), Some(56.0), Some(99.0)]),
            60_000,
        );
        assert_eq!(heating.phase, ThermalPhase::Heating);
        assert!(heating.slope_c_per_min.unwrap() > 0.0);
        assert!(heating.sustained);
        let cooling = thermal_trend(
            &samples(&[Some(60.0), Some(58.0), Some(56.0), Some(54.0), Some(52.0)]),
            60_000,
        );
        assert_eq!(cooling.phase, ThermalPhase::Cooling);
        assert!(cooling.slope_c_per_min.unwrap() < 0.0);
        let plateau = thermal_trend(
            &samples(&[Some(50.0), Some(50.1), Some(49.9), Some(50.0), Some(50.05)]),
            60_000,
        );
        assert_eq!(plateau.phase, ThermalPhase::Plateau);
        assert!(!plateau.sustained);
    }

    #[test]
    fn insufficient_and_gapped_data_are_explicit() {
        let report = thermal_trend(&samples(&[Some(50.0), None, Some(52.0)]), 60_000);
        assert_eq!(report.phase, ThermalPhase::Insufficient);
        assert!(
            report
                .limitations
                .iter()
                .any(|line| line.contains("Too few"))
        );
        let gapped = thermal_trend(
            &[
                ThermalSample {
                    at_ms: 0,
                    celsius: Some(50.0),
                    workload: WorkloadContext::CpuHeavy,
                },
                ThermalSample {
                    at_ms: 100_000,
                    celsius: Some(60.0),
                    workload: WorkloadContext::CpuHeavy,
                },
                ThermalSample {
                    at_ms: 101_000,
                    celsius: Some(59.0),
                    workload: WorkloadContext::CpuHeavy,
                },
                ThermalSample {
                    at_ms: 102_000,
                    celsius: Some(58.0),
                    workload: WorkloadContext::CpuHeavy,
                },
                ThermalSample {
                    at_ms: 103_000,
                    celsius: Some(57.0),
                    workload: WorkloadContext::CpuHeavy,
                },
                ThermalSample {
                    at_ms: 104_000,
                    celsius: Some(56.0),
                    workload: WorkloadContext::CpuHeavy,
                },
            ],
            10_000,
        );
        assert!(gapped.limitations.iter().any(|line| line.contains("gap")));
    }

    #[test]
    fn recovery_windows_describe_observed_cooling() {
        let windows = recovery_windows(
            &samples(&[
                Some(50.0),
                Some(60.0),
                Some(58.0),
                Some(56.0),
                Some(55.0),
                Some(56.0),
            ]),
            60_000,
        );
        assert_eq!(windows.len(), 1);
        let window = &windows[0];
        assert_eq!(window.peak_c, 60.0);
        assert_eq!(window.end_c, 55.0);
        assert_eq!(window.drop_c, 5.0);
        assert!(window.settled);
        assert!(
            window
                .limitations
                .iter()
                .any(|line| line.contains("Ambient"))
        );
    }

    #[test]
    fn throttling_needs_more_than_a_frequency_drop() {
        let reported =
            throttling_indicators(Some(3), Some(0.7), Some(95.0), Some(100.0), Some(90.0));
        assert!(reported.counter_reported);
        assert_eq!(reported.confidence, ConfidenceLevel::High);

        let inferred = throttling_indicators(None, Some(0.7), Some(99.0), Some(100.0), Some(90.0));
        assert!(!inferred.counter_reported);
        assert_eq!(inferred.confidence, ConfidenceLevel::Low);
        assert!(inferred.explanation.contains("candidate"));

        let frequency_only = throttling_indicators(None, Some(0.7), Some(60.0), None, Some(10.0));
        assert_eq!(frequency_only.confidence, ConfidenceLevel::Low);
        assert!(
            frequency_only
                .limitations
                .iter()
                .any(|line| line.contains("alone"))
        );
        assert!(!frequency_only.temperature_near_limit);

        let nothing = throttling_indicators(None, Some(1.0), Some(50.0), Some(100.0), Some(10.0));
        assert_eq!(nothing.confidence, ConfidenceLevel::Insufficient);
    }
}
