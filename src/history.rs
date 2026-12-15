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
}

impl MetricHistory {
    pub fn new(capacity: usize) -> Self {
        Self {
            points: RingBuffer::new(capacity),
            stats: Stats::default(),
        }
    }

    pub fn push(&mut self, at_ms: u64, value: Option<f64>) {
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

    /// Reduce the series to at most roughly `max_points` while keeping the
    /// minimum and maximum of each bucket and preserving trailing gaps.
    pub fn downsample(&self, max_points: usize) -> Vec<SeriesPoint> {
        let max_points = max_points.max(3);
        let len = self.points.len();
        if len <= max_points {
            return self.points.iter().copied().collect();
        }
        // Two values (min/max) per bucket plus one trailing point.
        let bucket_count = (max_points / 2).max(1);
        let bucket_size = len.div_ceil(bucket_count);
        let all: Vec<SeriesPoint> = self.points.iter().copied().collect();
        let mut output = Vec::with_capacity(max_points + bucket_count);
        for bucket in all.chunks(bucket_size) {
            let mut best_min: Option<SeriesPoint> = None;
            let mut best_max: Option<SeriesPoint> = None;
            for point in bucket {
                let Some(value) = point.value.filter(|v| v.is_finite()) else {
                    continue;
                };
                if best_min.is_none_or(|candidate| value < candidate.value.unwrap_or(f64::INFINITY))
                {
                    best_min = Some(SeriesPoint {
                        at_ms: point.at_ms,
                        value: Some(value),
                    });
                }
                if best_max
                    .is_none_or(|candidate| value > candidate.value.unwrap_or(f64::NEG_INFINITY))
                {
                    best_max = Some(SeriesPoint {
                        at_ms: point.at_ms,
                        value: Some(value),
                    });
                }
            }
            let last = *bucket.last().expect("chunks are never empty");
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
            // Preserve a gap at the end of the bucket so the renderer breaks
            // the line instead of interpolating through missing data.
            if last.value.is_none() {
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
    fn downsample_of_short_series_is_identity() {
        let mut history = MetricHistory::new(10);
        history.push(1, Some(1.0));
        history.push(2, Some(2.0));
        let reduced = history.downsample(20);
        assert_eq!(reduced.len(), 2);
    }
}
