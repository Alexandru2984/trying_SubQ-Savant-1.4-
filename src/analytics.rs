//! Range selection statistics and a bounded searchable local timeline.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::history::SeriesPoint;

/// Inclusive time selection, normalized so start <= end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSelection {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimeSelection {
    pub fn new(first: u64, second: u64) -> Self {
        Self {
            start_ms: first.min(second),
            end_ms: first.max(second),
        }
    }

    pub fn contains(&self, at_ms: u64) -> bool {
        at_ms >= self.start_ms && at_ms <= self.end_ms
    }

    pub fn span_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Exact statistics over stored observations inside a selection.
///
/// Percentiles are nearest-rank over the valid values, not estimates from a
/// downsampled visualization.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RangeStatistics {
    pub samples: u64,
    pub valid: u64,
    pub missing: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub median: Option<f64>,
    pub p95: Option<f64>,
    pub p99: Option<f64>,
}

/// Exact statistics from raw points within the selection.
pub fn range_statistics(points: &[SeriesPoint], selection: TimeSelection) -> RangeStatistics {
    let samples = points
        .iter()
        .filter(|point| selection.contains(point.at_ms))
        .count() as u64;
    let mut values: Vec<f64> = points
        .iter()
        .filter(|point| selection.contains(point.at_ms))
        .filter_map(|point| point.value.filter(|value| value.is_finite()))
        .collect();
    let valid = values.len() as u64;
    if values.is_empty() {
        return RangeStatistics {
            samples,
            valid,
            missing: samples - valid,
            ..RangeStatistics::default()
        };
    }
    values.sort_by(f64::total_cmp);
    let percentile = |fraction: f64| -> f64 {
        let rank = ((values.len() as f64 * fraction).ceil() as usize).clamp(1, values.len());
        values[rank - 1]
    };
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let median = percentile(0.5);
    RangeStatistics {
        samples,
        valid,
        missing: samples - valid,
        min: Some(values[0]),
        max: Some(values[values.len() - 1]),
        mean: Some(mean),
        median: Some(median),
        p95: Some(percentile(0.95)),
        p99: Some(percentile(0.99)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Alert,
    Diagnostic,
    Benchmark,
    Recording,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Diagnostic => "diagnostic",
            Self::Benchmark => "benchmark",
            Self::Recording => "recording",
        }
    }
}

/// One entry in the local timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub at_ms: u64,
    pub kind: EventKind,
    pub text: String,
    pub metric: Option<String>,
}

impl TimelineEvent {
    fn matches(&self, needle: &str) -> bool {
        self.kind.label().contains(needle)
            || self.text.to_lowercase().contains(needle)
            || self
                .metric
                .as_deref()
                .is_some_and(|metric| metric.to_lowercase().contains(needle))
    }
}

/// Bounded, newest-last event log.
#[derive(Debug)]
pub struct Timeline {
    events: VecDeque<TimelineEvent>,
    capacity: usize,
}

impl Timeline {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn push(&mut self, event: TimelineEvent) {
        if self.events.len() == self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Case-insensitive search over kind, text and metric, newest first.
    pub fn search(&self, query: &str) -> Vec<&TimelineEvent> {
        let needle = query.trim().to_lowercase();
        self.events
            .iter()
            .rev()
            .filter(|event| needle.is_empty() || event.matches(&needle))
            .collect()
    }

    /// Events inside a selection, newest first.
    pub fn in_range(&self, selection: TimeSelection) -> Vec<&TimelineEvent> {
        self.events
            .iter()
            .rev()
            .filter(|event| selection.contains(event.at_ms))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(at_ms: u64, value: Option<f64>) -> SeriesPoint {
        SeriesPoint { at_ms, value }
    }

    #[test]
    fn selection_normalizes_and_includes_boundaries() {
        let selection = TimeSelection::new(500, 100);
        assert_eq!(selection.start_ms, 100);
        assert_eq!(selection.end_ms, 500);
        assert_eq!(selection.span_ms(), 400);
        assert!(selection.contains(100));
        assert!(selection.contains(500));
        assert!(!selection.contains(501));
    }

    #[test]
    fn range_statistics_are_exact_and_ignore_gaps() {
        let points = vec![
            point(0, Some(1.0)),
            point(100, Some(9.0)),
            point(200, None),
            point(300, Some(5.0)),
            point(400, Some(3.0)),
            point(500, Some(100.0)),
        ];
        let stats = range_statistics(&points, TimeSelection::new(0, 400));
        assert_eq!(stats.samples, 5);
        assert_eq!(stats.valid, 4);
        assert_eq!(stats.missing, 1);
        assert_eq!(stats.min, Some(1.0));
        assert_eq!(stats.max, Some(9.0));
        assert_eq!(stats.mean, Some(4.5));
        assert_eq!(stats.median, Some(3.0));
        assert_eq!(stats.p95, Some(9.0));
        assert_eq!(stats.p99, Some(9.0));
    }

    #[test]
    fn empty_and_all_missing_ranges_are_explicit() {
        let points = vec![point(10, None), point(20, None)];
        let stats = range_statistics(&points, TimeSelection::new(0, 30));
        assert_eq!(stats.samples, 2);
        assert_eq!(stats.valid, 0);
        assert_eq!(stats.missing, 2);
        assert_eq!(stats.min, None);
        assert_eq!(stats.mean, None);
        let empty = range_statistics(&points, TimeSelection::new(100, 200));
        assert_eq!(empty.samples, 0);
        assert_eq!(empty.missing, 0);
    }

    #[test]
    fn nearest_rank_percentiles() {
        let points: Vec<SeriesPoint> = (1..=100)
            .map(|value| point(value as u64, Some(value as f64)))
            .collect();
        let stats = range_statistics(&points, TimeSelection::new(0, 1000));
        assert_eq!(stats.p95, Some(95.0));
        assert_eq!(stats.p99, Some(99.0));
        assert_eq!(stats.median, Some(50.0));
    }

    #[test]
    fn timeline_is_bounded_searchable_and_range_filtered() {
        let mut timeline = Timeline::new(3);
        for (at, kind, text) in [
            (100u64, EventKind::Recording, "Recording started"),
            (200, EventKind::Benchmark, "CPU integer completed"),
            (300, EventKind::Alert, "CPU temperature threshold"),
            (
                400,
                EventKind::Diagnostic,
                "Thermal throttle counter increased",
            ),
        ] {
            timeline.push(TimelineEvent {
                at_ms: at,
                kind,
                text: text.to_string(),
                metric: (kind != EventKind::Diagnostic).then(|| "cpu".to_string()),
            });
        }
        assert_eq!(timeline.len(), 3, "bounded capacity");
        assert!(
            timeline.search("recording").is_empty(),
            "oldest was evicted"
        );
        let found = timeline.search("CPU");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].at_ms, 300, "newest first");
        assert_eq!(timeline.search("diagnostic").len(), 1);
        let in_range = timeline.in_range(TimeSelection::new(250, 400));
        assert_eq!(in_range.len(), 2);
        assert_eq!(in_range[0].at_ms, 400);
        assert_eq!(
            timeline.search("   ").len(),
            3,
            "empty query returns everything"
        );
    }
}
