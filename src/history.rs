//! Bounded in-memory metric history with session statistics and peak-
//! preserving downsampling for chart rendering.

use std::collections::VecDeque;

/// A fixed-capacity FIFO buffer.
#[derive(Debug, Clone)]
pub struct RingBuffer<T> {
    capacity: usize,
    items: VecDeque<T>,
}

impl<T> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: VecDeque::with_capacity(capacity.min(4096)),
        }
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() == self.capacity {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }

    pub fn latest(&self) -> Option<&T> {
        self.items.back()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// One timestamped value; `None` means the metric was unavailable at that
/// moment and must not be drawn as a continuous line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesPoint {
    pub at_ms: u64,
    pub value: Option<f64>,
}

/// Minimum, maximum and average over the values seen since the last reset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub min: Option<f64>,
    pub max: Option<f64>,
    sum: f64,
    count: u64,
}

impl Stats {
    pub fn observe(&mut self, value: f64) {
        if !value.is_finite() {
            return;
        }
        self.min = Some(self.min.map_or(value, |min| min.min(value)));
        self.max = Some(self.max.map_or(value, |max| max.max(value)));
        self.sum += value;
        self.count += 1;
    }

    pub fn average(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum / self.count as f64)
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Bounded history for one metric plus its statistics.
#[derive(Debug, Clone)]
pub struct MetricHistory {
    points: RingBuffer<SeriesPoint>,
    stats: Stats,
    clock_discontinuities: u64,
}

impl MetricHistory {
    pub fn new(capacity: usize) -> Self {
        Self {
            points: RingBuffer::new(capacity),
            stats: Stats::default(),
            clock_discontinuities: 0,
        }
    }

    /// Append one observation.
    ///
    /// A timestamp earlier than the newest stored point means the wall clock
    /// moved backwards (NTP correction, manual change). Mixing the two
    /// timebases would leave the buffer unsorted and break binary-search
    /// consumers, so the bounded *live* window is reset and the discontinuity
    /// is counted. Recorded history in SQLite is not touched.
    pub fn push(&mut self, at_ms: u64, value: Option<f64>) {
        if self.points.latest().is_some_and(|last| at_ms < last.at_ms) {
            self.points.clear();
            self.stats.reset();
            self.clock_discontinuities = self.clock_discontinuities.saturating_add(1);
        }
        if let Some(value) = value.filter(|v| v.is_finite()) {
            self.stats.observe(value);
            self.points.push(SeriesPoint {
                at_ms,
                value: Some(value),
            });
        } else {
            self.points.push(SeriesPoint { at_ms, value: None });
        }
    }

    /// Number of wall-clock rollbacks observed by this live window.
    pub fn clock_discontinuities(&self) -> u64 {
        self.clock_discontinuities
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn stats_mut(&mut self) -> &mut Stats {
        &mut self.stats
    }

    pub fn reset_stats(&mut self) {
        self.stats.reset();
    }

    pub fn latest(&self) -> Option<SeriesPoint> {
        self.points.latest().copied()
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn points(&self) -> impl Iterator<Item = &SeriesPoint> {
        self.points.iter()
    }

    pub fn clear(&mut self) {
        self.points.clear();
        self.stats.reset();
    }

    /// Resize the buffer, keeping the most recent points and the statistics.
    pub fn resize(&mut self, capacity: usize) {
        let capacity = capacity.max(1);
        if capacity == self.points.capacity() {
            return;
        }
        let mut rebuilt = RingBuffer::new(capacity);
        for point in self.points.iter() {
            rebuilt.push(*point);
        }
        self.points = rebuilt;
    }

    /// Points inside the trailing time window, preserving exact timestamps.
    pub fn recent(&self, now_ms: u64, window_ms: u64) -> Vec<SeriesPoint> {
        let start = now_ms.saturating_sub(window_ms);
        self.points
            .iter()
            .filter(|point| point.at_ms >= start)
            .copied()
            .collect()
    }

    /// Recent points, peak-preserving downsampled for rendering.
    pub fn recent_downsampled(
        &self,
        now_ms: u64,
        window_ms: u64,
        max_points: usize,
    ) -> Vec<SeriesPoint> {
        let points = self.recent(now_ms, window_ms);
        downsample_points(&points, max_points)
    }

    /// Reduce the series to at most roughly `max_points` while keeping the
    /// minimum and maximum of each bucket and preserving trailing gaps.
    pub fn downsample(&self, max_points: usize) -> Vec<SeriesPoint> {
        let all: Vec<SeriesPoint> = self.points.iter().copied().collect();
        downsample_points(&all, max_points)
    }
}

/// Nearest sample by timestamp. Ties prefer the earlier sample.
pub fn nearest_point(points: &[SeriesPoint], target_ms: u64) -> Option<SeriesPoint> {
    if points.is_empty() {
        return None;
    }
    match points.binary_search_by_key(&target_ms, |point| point.at_ms) {
        Ok(index) => Some(points[index]),
        Err(index) => {
            let before = index.checked_sub(1).map(|index| points[index]);
            let after = points.get(index).copied();
            match (before, after) {
                (Some(before), Some(after)) => Some(
                    if target_ms.saturating_sub(before.at_ms)
                        <= after.at_ms.saturating_sub(target_ms)
                    {
                        before
                    } else {
                        after
                    },
                ),
                (Some(before), None) => Some(before),
                (None, Some(after)) => Some(after),
                (None, None) => None,
            }
        }
    }
}

/// Map a timestamp into a 0..=1 position inside a time range.
pub fn fraction_at(at_ms: u64, start_ms: u64, end_ms: u64) -> Option<f32> {
    if end_ms <= start_ms {
        return None;
    }
    Some(((at_ms.clamp(start_ms, end_ms) - start_ms) as f64 / (end_ms - start_ms) as f64) as f32)
}

/// Inverse of [`fraction_at`], clamped to the range.
pub fn timestamp_at_fraction(fraction: f32, start_ms: u64, end_ms: u64) -> u64 {
    if end_ms <= start_ms {
        return start_ms;
    }
    let fraction = fraction.clamp(0.0, 1.0) as f64;
    start_ms + ((end_ms - start_ms) as f64 * fraction) as u64
}

/// Aggregates a chronological stream into time buckets, preserving each
/// bucket's minimum and maximum and emitting an explicit gap when a bucket
/// contains only missing values. Memory is bounded by the number of buckets.
#[derive(Debug)]
pub struct BucketAggregator {
    bucket_ms: u64,
    current: Option<u64>,
    min: Option<SeriesPoint>,
    max: Option<SeriesPoint>,
    last: Option<SeriesPoint>,
    any_valid: bool,
    first_missing: Option<SeriesPoint>,
    first: Option<SeriesPoint>,
    output: Vec<SeriesPoint>,
}

impl BucketAggregator {
    pub fn new(bucket_ms: u64) -> Self {
        Self {
            bucket_ms: bucket_ms.max(1),
            current: None,
            min: None,
            max: None,
            last: None,
            any_valid: false,
            first_missing: None,
            first: None,
            output: Vec::new(),
        }
    }

    pub fn push(&mut self, point: SeriesPoint) {
        let index = point.at_ms / self.bucket_ms;
        if self.current.is_some_and(|current| current != index) {
            self.flush();
        }
        self.current = Some(index);
        if self.first.is_none() {
            self.first = Some(point);
        }
        self.last = Some(point);
        if point.value.is_none() && self.first_missing.is_none() {
            self.first_missing = Some(point);
        }
        if let Some(value) = point.value.filter(|value| value.is_finite()) {
            self.any_valid = true;
            if self
                .min
                .is_none_or(|min| value < min.value.unwrap_or(f64::INFINITY))
            {
                self.min = Some(point);
            }
            if self
                .max
                .is_none_or(|max| value > max.value.unwrap_or(f64::NEG_INFINITY))
            {
                self.max = Some(point);
            }
        }
    }

    fn flush(&mut self) {
        if self.current.is_none() {
            return;
        }
        if self.any_valid {
            let mut points = Vec::with_capacity(3);
            if let (Some(min), Some(max)) = (self.min, self.max) {
                points.push(min);
                if max.at_ms != min.at_ms {
                    points.push(max);
                }
            }
            // A mixed bucket keeps an explicit missing marker as well.
            if let Some(missing) = self.first_missing {
                points.push(missing);
            }
            points.sort_by_key(|point| point.at_ms);
            self.output.extend(points);
        } else if let Some(last) = self.last {
            self.output.push(SeriesPoint {
                at_ms: last.at_ms,
                value: None,
            });
        }
        self.current = None;
        self.min = None;
        self.max = None;
        self.last = None;
        self.any_valid = false;
        self.first_missing = None;
    }

    /// First and last raw observations seen (not necessarily emitted).
    pub fn bounds(&self) -> (Option<SeriesPoint>, Option<SeriesPoint>) {
        (self.first, self.last)
    }

    pub fn finish(mut self) -> Vec<SeriesPoint> {
        self.flush();
        self.output
    }
}

/// Peak-preserving downsampling: each bucket keeps its minimum and maximum
/// and a trailing gap marker, so missing data is never bridged.
pub fn downsample_points(all: &[SeriesPoint], max_points: usize) -> Vec<SeriesPoint> {
    let max_points = max_points.max(3);
    let len = all.len();
    if len <= max_points {
        return all.to_vec();
    }
    let bucket_count = (max_points / 2).max(1);
    let bucket_size = len.div_ceil(bucket_count);
    let mut output = Vec::with_capacity(max_points + bucket_count);
    for bucket in all.chunks(bucket_size) {
        let mut best_min: Option<SeriesPoint> = None;
        let mut best_max: Option<SeriesPoint> = None;
        for point in bucket {
            let Some(value) = point.value.filter(|value| value.is_finite()) else {
                continue;
            };
            if best_min.is_none_or(|candidate| value < candidate.value.unwrap_or(f64::INFINITY)) {
                best_min = Some(SeriesPoint {
                    at_ms: point.at_ms,
                    value: Some(value),
                });
            }
            if best_max.is_none_or(|candidate| value > candidate.value.unwrap_or(f64::NEG_INFINITY))
            {
                best_max = Some(SeriesPoint {
                    at_ms: point.at_ms,
                    value: Some(value),
                });
            }
        }
        if let (Some(min), Some(max)) = (best_min, best_max) {
            if min.at_ms <= max.at_ms {
                output.push(min);
                if max.at_ms != min.at_ms {
                    output.push(max);
                }
            } else {
                output.push(max);
                output.push(min);
            }
        }
        if let Some(last) = bucket.last().copied()
            && last.value.is_none()
        {
            output.push(last);
        }
    }
    if let Some(last) = all.last().copied()
        && output.last().map(|point| point.at_ms) != Some(last.at_ms)
    {
        output.push(last);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_is_bounded_and_ordered() {
        let mut buffer = RingBuffer::new(3);
        for value in 1..=5 {
            buffer.push(value);
        }
        assert_eq!(buffer.len(), 3);
        assert_eq!(buffer.iter().copied().collect::<Vec<_>>(), vec![3, 4, 5]);
        assert_eq!(buffer.latest(), Some(&5));
        buffer.clear();
        assert!(buffer.is_empty());
    }

    #[test]
    fn clock_rollback_resets_the_live_window_instead_of_mixing_timebases() {
        let mut history = MetricHistory::new(8);
        history.push(1_000, Some(1.0));
        history.push(2_000, Some(2.0));
        assert_eq!(history.clock_discontinuities(), 0);

        // Wall clock moved backwards: the old window cannot stay sorted.
        history.push(500, Some(3.0));
        assert_eq!(history.clock_discontinuities(), 1);
        assert_eq!(history.len(), 1);
        assert_eq!(
            history.latest(),
            Some(SeriesPoint {
                at_ms: 500,
                value: Some(3.0)
            })
        );
        // Statistics restart with the window instead of mixing timebases.
        assert_eq!(history.stats().count(), 1);

        history.push(600, Some(4.0));
        assert_eq!(history.len(), 2);
        assert_eq!(history.clock_discontinuities(), 1);
        let points: Vec<_> = history.points().copied().collect();
        assert!(points.windows(2).all(|pair| pair[0].at_ms <= pair[1].at_ms));
        // Binary-search consumers stay correct because the invariant holds.
        assert_eq!(
            nearest_point(&points, 590).map(|point| point.at_ms),
            Some(600)
        );
    }

    #[test]
    fn forward_suspend_gap_is_preserved_not_reset() {
        let mut history = MetricHistory::new(8);
        history.push(1_000, Some(1.0));
        // A suspend/resume gap moves the clock forward: ordering is intact, so
        // the gap must remain visible rather than resetting the window.
        history.push(3_600_000, Some(2.0));
        assert_eq!(history.clock_discontinuities(), 0);
        assert_eq!(history.len(), 2);
        let recent = history.recent(3_600_000, 10_000);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].at_ms, 3_600_000);
    }

    #[test]
    fn stats_ignore_missing_and_non_finite_values() {
        let mut stats = Stats::default();
        stats.observe(10.0);
        stats.observe(-5.0);
        stats.observe(f64::NAN);
        assert_eq!(stats.min, Some(-5.0));
        assert_eq!(stats.max, Some(10.0));
        assert_eq!(stats.average(), Some(2.5));
        assert_eq!(stats.count(), 2);
        stats.reset();
        assert_eq!(stats.average(), None);
    }

    #[test]
    fn history_preserves_gaps() {
        let mut history = MetricHistory::new(8);
        history.push(1, Some(1.0));
        history.push(2, None);
        history.push(3, Some(3.0));
        let values: Vec<Option<f64>> = history.points().map(|point| point.value).collect();
        assert_eq!(values, vec![Some(1.0), None, Some(3.0)]);
        assert_eq!(history.stats().count(), 2);
    }

    #[test]
    fn downsample_is_bounded_and_preserves_peaks() {
        let mut history = MetricHistory::new(1000);
        for index in 0..1000u64 {
            let value = if index == 500 {
                999.0
            } else if index == 700 {
                -42.0
            } else {
                (index % 10) as f64
            };
            history.push(index, Some(value));
        }
        let reduced = history.downsample(100);
        assert!(reduced.len() <= 120, "got {} points", reduced.len());
        let values: Vec<f64> = reduced.iter().filter_map(|point| point.value).collect();
        assert!(values.contains(&999.0), "maximum must be preserved");
        assert!(values.contains(&-42.0), "minimum must be preserved");
        assert_eq!(reduced.last().unwrap().at_ms, 999);
    }

    #[test]
    fn downsample_preserves_trailing_gap() {
        let mut history = MetricHistory::new(100);
        for index in 0..50u64 {
            history.push(index, Some(index as f64));
        }
        for index in 50..60u64 {
            history.push(index, None);
        }
        let reduced = history.downsample(10);
        assert_eq!(reduced.last().unwrap().value, None);
    }

    #[test]
    fn bucket_aggregation_preserves_peaks_and_gaps() {
        let mut aggregator = BucketAggregator::new(100);
        for (at, value) in [
            (10u64, Some(5.0)),
            (20, Some(1.0)),
            (30, Some(9.0)),
            (110, None),
            (120, None),
            (210, Some(3.0)),
        ] {
            aggregator.push(SeriesPoint { at_ms: at, value });
        }
        let points = aggregator.finish();
        // Bucket 0 keeps min then max; bucket 1 is an explicit gap; bucket 2 has one value.
        assert_eq!(points.len(), 4, "{points:?}");
        assert_eq!(points[0].value, Some(1.0));
        assert_eq!(points[1].value, Some(9.0));
        assert_eq!(points[2].value, None);
        assert_eq!(points[3].at_ms, 210);
        assert_eq!(points[3].value, Some(3.0));
        assert!(points.windows(2).all(|pair| pair[0].at_ms <= pair[1].at_ms));
    }

    #[test]
    fn mixed_bucket_keeps_a_missing_marker() {
        let mut aggregator = BucketAggregator::new(100);
        for (at, value) in [(10u64, Some(1.0)), (40, None), (90, Some(9.0))] {
            aggregator.push(SeriesPoint { at_ms: at, value });
        }
        let points = aggregator.finish();
        assert_eq!(points.len(), 3, "{points:?}");
        assert_eq!(points[0].value, Some(1.0));
        assert_eq!(points[1].value, None);
        assert_eq!(points[1].at_ms, 40);
        assert_eq!(points[2].value, Some(9.0));
        assert!(points.windows(2).all(|pair| pair[0].at_ms <= pair[1].at_ms));
    }

    #[test]
    fn nearest_point_uses_timestamps() {
        let points = vec![
            SeriesPoint {
                at_ms: 100,
                value: Some(1.0),
            },
            SeriesPoint {
                at_ms: 300,
                value: None,
            },
            SeriesPoint {
                at_ms: 900,
                value: Some(9.0),
            },
        ];
        assert_eq!(nearest_point(&points, 90).unwrap().at_ms, 100);
        assert_eq!(nearest_point(&points, 150).unwrap().at_ms, 100);
        assert_eq!(
            nearest_point(&points, 250).unwrap().at_ms,
            300,
            "a gap is still a sample"
        );
        assert_eq!(nearest_point(&points, 301).unwrap().at_ms, 300);
        assert_eq!(nearest_point(&points, 10_000).unwrap().at_ms, 900);
        assert!(nearest_point(&[], 1).is_none());
    }

    #[test]
    fn fraction_and_timestamp_round_trip() {
        assert_eq!(fraction_at(150, 100, 200), Some(0.5));
        assert_eq!(fraction_at(0, 100, 200), Some(0.0));
        assert_eq!(fraction_at(1000, 100, 200), Some(1.0));
        assert_eq!(fraction_at(150, 200, 100), None);
        assert_eq!(timestamp_at_fraction(0.5, 100, 200), 150);
        assert_eq!(timestamp_at_fraction(-1.0, 100, 200), 100);
        assert_eq!(timestamp_at_fraction(2.0, 100, 200), 200);
        assert_eq!(timestamp_at_fraction(0.5, 200, 100), 200);
    }

    #[test]
    fn recent_window_uses_real_timestamps() {
        let mut history = MetricHistory::new(100);
        // Irregular spacing: 0, 1s, 10s, 11s.
        for (at, value) in [(0u64, 1.0), (1_000, 2.0), (10_000, 3.0), (11_000, 4.0)] {
            history.push(at, Some(value));
        }
        let recent = history.recent(11_000, 2_000);
        assert_eq!(recent.len(), 2, "only points from the last 2 s");
        assert_eq!(recent[0].at_ms, 10_000);
        assert_eq!(recent[1].at_ms, 11_000);
        assert!(history.recent(11_000, 100_000).len() == 4);
        assert!(
            history
                .recent(11_000, 0)
                .iter()
                .all(|point| point.at_ms >= 11_000)
        );
    }

    #[test]
    fn resizing_keeps_recent_points_and_statistics() {
        let mut history = MetricHistory::new(10);
        for index in 0..10u64 {
            history.push(index, Some(index as f64));
        }
        let stats_before = history.stats().clone();
        history.resize(4);
        let points: Vec<u64> = history.points().map(|point| point.at_ms).collect();
        assert_eq!(points, vec![6, 7, 8, 9], "most recent points survive");
        assert_eq!(history.stats(), &stats_before);
        history.resize(20);
        assert_eq!(history.len(), 4);
        history.push(20, Some(20.0));
        assert_eq!(history.len(), 5);
    }

    #[test]
    fn downsampling_never_exceeds_a_bounded_multiple() {
        let points: Vec<SeriesPoint> = (0..5000u64)
            .map(|index| SeriesPoint {
                at_ms: index,
                value: Some((index % 71) as f64),
            })
            .collect();
        let reduced = downsample_points(&points, 200);
        assert!(reduced.len() <= 300, "got {}", reduced.len());
        assert_eq!(reduced.last().unwrap().at_ms, 4999);
    }

    #[test]
    fn downsample_of_short_series_is_identity() {
        let mut history = MetricHistory::new(10);
        history.push(1, Some(1.0));
        history.push(2, Some(2.0));
        let reduced = history.downsample(20);
        assert_eq!(reduced.len(), 2);
    }
}
