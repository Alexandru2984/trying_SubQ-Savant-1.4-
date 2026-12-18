//! Comparative performance reports and telemetry windows.
//!
//! Comparisons reuse the benchmark suite's compatibility rules. Environment
//! differences are reported rather than hidden, and telemetry summaries are
//! exact statistics over retained series points with explicit gaps.

use serde::{Deserialize, Serialize};

use crate::analytics::{RangeStatistics, TimeSelection, range_statistics};
use crate::bench_suite::{ComparableRun, compare_runs};
use crate::benchmark::{BenchmarkEnvironment, BenchmarkResult};
use crate::history::SeriesPoint;

/// One telemetry metric summarized over a benchmark window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryWindowSummary {
    pub metric_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub statistics: RangeStatistics,
}

impl TelemetryWindowSummary {
    pub fn from_points(
        metric_id: impl Into<String>,
        points: &[SeriesPoint],
        selection: TimeSelection,
    ) -> Self {
        Self {
            metric_id: metric_id.into(),
            start_ms: selection.start_ms,
            end_ms: selection.end_ms,
            statistics: range_statistics(points, selection),
        }
    }
}

/// Before/during/after windows around an event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowComparison {
    pub before: Option<TelemetryWindowSummary>,
    pub during: Option<TelemetryWindowSummary>,
    pub after: Option<TelemetryWindowSummary>,
}

pub fn compare_windows(
    metric_id: &str,
    points: &[SeriesPoint],
    during: TimeSelection,
    before_span_ms: u64,
    after_span_ms: u64,
) -> WindowComparison {
    let before = TimeSelection::new(
        during.start_ms.saturating_sub(before_span_ms),
        during.start_ms.saturating_sub(1),
    );
    let after = TimeSelection::new(
        during.end_ms.saturating_add(1),
        during.end_ms.saturating_add(after_span_ms),
    );
    WindowComparison {
        before: Some(TelemetryWindowSummary::from_points(
            metric_id, points, before,
        )),
        during: Some(TelemetryWindowSummary::from_points(
            metric_id, points, during,
        )),
        after: Some(TelemetryWindowSummary::from_points(
            metric_id, points, after,
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentDifference {
    pub field: String,
    pub baseline: String,
    pub candidate: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkSide {
    pub at_ms: u64,
    pub app_version: String,
    pub cpu_model: Option<String>,
    pub environment: BenchmarkEnvironment,
    pub throughput: Option<f64>,
    pub operation_unit: String,
    pub repeat_count: Option<u32>,
    pub coefficient_of_variation: Option<f64>,
}

impl BenchmarkSide {
    fn from_result(result: &BenchmarkResult) -> Self {
        Self {
            at_ms: result.started_at_ms,
            app_version: result.app_version.clone(),
            cpu_model: result.cpu_model.clone(),
            environment: result.environment.clone(),
            throughput: result
                .throughput_ops_per_sec
                .or(result.throughput_bytes_per_sec),
            operation_unit: result.operation_unit.clone(),
            repeat_count: result.repeat_count,
            coefficient_of_variation: result.throughput_cv,
        }
    }
}

/// One comparison with performance, environment and telemetry context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerformanceComparison {
    pub workload: String,
    pub baseline: BenchmarkSide,
    pub candidate: BenchmarkSide,
    pub compatible: bool,
    pub relative: Option<f64>,
    pub percent: Option<f64>,
    pub incompatibility: Option<String>,
    pub environment_differences: Vec<EnvironmentDifference>,
    pub telemetry: Vec<TelemetryWindowSummary>,
    pub limitations: Vec<String>,
}

impl PerformanceComparison {
    pub fn attach_telemetry(&mut self, summaries: Vec<TelemetryWindowSummary>) {
        self.telemetry = summaries;
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn render_text(&self) -> String {
        let mut output = String::new();
        output.push_str(&format!("Benchmark comparison: {}\n", self.workload));
        output.push_str(&format!(
            "A {} ({}) -> B {} ({})\n",
            self.baseline.app_version,
            self.baseline.at_ms,
            self.candidate.app_version,
            self.candidate.at_ms
        ));
        match (self.relative, self.percent) {
            (Some(relative), Some(percent)) => output.push_str(&format!(
                "Relative throughput: {relative:.4}x ({percent:+.2} %)\n"
            )),
            _ => output.push_str(&format!(
                "Not comparable: {}\n",
                self.incompatibility
                    .as_deref()
                    .unwrap_or("missing throughput")
            )),
        }
        if !self.environment_differences.is_empty() {
            output.push_str("Environment differences:\n");
            for difference in &self.environment_differences {
                output.push_str(&format!(
                    "  {}: {} -> {}\n",
                    difference.field, difference.baseline, difference.candidate
                ));
            }
        }
        if !self.telemetry.is_empty() {
            output.push_str("Telemetry:\n");
            for summary in &self.telemetry {
                output.push_str(&format!(
                    "  {} [{}..{}] samples {} valid {} missing {} min {:?} max {:?} mean {:?} p95 {:?}\n",
                    summary.metric_id,
                    summary.start_ms,
                    summary.end_ms,
                    summary.statistics.samples,
                    summary.statistics.valid,
                    summary.statistics.missing,
                    summary.statistics.min,
                    summary.statistics.max,
                    summary.statistics.mean,
                    summary.statistics.p95
                ));
            }
        }
        for limitation in &self.limitations {
            output.push_str(&format!("Limitation: {limitation}\n"));
        }
        output
    }

    pub fn render_csv(&self) -> String {
        let mut output = String::from(
            "workload,side,at_ms,app_version,throughput,operation_unit,relative,percent\n",
        );
        output.push_str(&format!(
            "{},baseline,{},{},{},{},,{}\n",
            csv(&self.workload),
            self.baseline.at_ms,
            csv(&self.baseline.app_version),
            optional(self.baseline.throughput),
            csv(&self.baseline.operation_unit),
            ""
        ));
        output.push_str(&format!(
            "{},candidate,{},{},{},{},{},{}\n",
            csv(&self.workload),
            self.candidate.at_ms,
            csv(&self.candidate.app_version),
            optional(self.candidate.throughput),
            csv(&self.candidate.operation_unit),
            optional(self.relative),
            optional(self.percent)
        ));
        output
    }

    pub fn render_html(&self) -> String {
        let verdict = match (self.relative, self.percent) {
            (Some(relative), Some(percent)) => {
                format!("{relative:.4}x ({percent:+.2} %)")
            }
            _ => format!(
                "Not comparable: {}",
                self.incompatibility
                    .as_deref()
                    .unwrap_or("missing throughput")
            ),
        };
        let differences = self
            .environment_differences
            .iter()
            .map(|difference| {
                format!(
                    "<li><b>{}</b>: {} → {}</li>",
                    escape(&difference.field),
                    escape(&difference.baseline),
                    escape(&difference.candidate)
                )
            })
            .collect::<String>();
        let telemetry = self
            .telemetry
            .iter()
            .map(|summary| {
                format!(
                    "<li>{} [{}..{}]: samples {}, valid {}, missing {}, min {:?}, max {:?}, mean {:?}, p95 {:?}</li>",
                    escape(&summary.metric_id),
                    summary.start_ms,
                    summary.end_ms,
                    summary.statistics.samples,
                    summary.statistics.valid,
                    summary.statistics.missing,
                    summary.statistics.min,
                    summary.statistics.max,
                    summary.statistics.mean,
                    summary.statistics.p95
                )
            })
            .collect::<String>();
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>Benchmark comparison</title>\
             <style>body{{font-family:system-ui,sans-serif;margin:2rem}}li{{margin:.25rem 0}}</style></head>\
             <body><h1>Benchmark comparison: {}</h1><p>{}</p>\
             <h2>Environment differences</h2><ul>{differences}</ul>\
             <h2>Telemetry</h2><ul>{telemetry}</ul></body></html>",
            escape(&self.workload),
            escape(&verdict)
        )
    }
}

/// Compare two benchmark results with explicit compatibility and environment
/// reporting.
pub fn compare_benchmarks(
    baseline: &BenchmarkResult,
    candidate: &BenchmarkResult,
) -> PerformanceComparison {
    let baseline_side = BenchmarkSide::from_result(baseline);
    let candidate_side = BenchmarkSide::from_result(candidate);
    let (compatible, relative, percent, incompatibility) =
        match (comparable(baseline), comparable(candidate)) {
            (Some(baseline), Some(candidate)) => match compare_runs(&baseline, &candidate) {
                Ok(comparison) => (
                    true,
                    Some(comparison.relative),
                    Some(comparison.percent),
                    None,
                ),
                Err(error) => (false, None, None, Some(error.label_key().to_string())),
            },
            (None, _) | (_, None) => (
                false,
                None,
                None,
                Some("benchmark has no comparable throughput".to_string()),
            ),
        };
    let environment_differences =
        environment_differences(&baseline_side.environment, &candidate_side.environment);
    let mut limitations = Vec::new();
    if baseline_side.repeat_count.unwrap_or(1) < 2 || candidate_side.repeat_count.unwrap_or(1) < 2 {
        limitations.push("single measured trial on at least one side".to_string());
    }
    if !environment_differences.is_empty() {
        limitations.push("execution environment differs between runs".to_string());
    }
    if baseline_side.throughput.is_none() || candidate_side.throughput.is_none() {
        limitations.push("throughput is missing on at least one side".to_string());
    }
    PerformanceComparison {
        workload: baseline.workload.as_str().to_string(),
        baseline: baseline_side,
        candidate: candidate_side,
        compatible,
        relative,
        percent,
        incompatibility,
        environment_differences,
        telemetry: Vec::new(),
        limitations,
    }
}

fn comparable(result: &BenchmarkResult) -> Option<ComparableRun> {
    if result.cancelled || result.error.is_some() {
        return None;
    }
    Some(ComparableRun {
        workload: result.workload.as_str(),
        workload_version: result.workload_version,
        operation_unit: result.operation_unit.clone(),
        threads: result.threads,
        throughput: result
            .throughput_ops_per_sec
            .or(result.throughput_bytes_per_sec)?,
        parameters: result.workload_parameters.clone(),
        adapter_class: result.adapter_class.clone(),
    })
}

fn environment_differences(
    baseline: &BenchmarkEnvironment,
    candidate: &BenchmarkEnvironment,
) -> Vec<EnvironmentDifference> {
    let mut differences = Vec::new();
    let mut compare = |field: &str, left: Option<String>, right: Option<String>| {
        if left != right {
            differences.push(EnvironmentDifference {
                field: field.to_string(),
                baseline: left.unwrap_or_else(|| "unavailable".to_string()),
                candidate: right.unwrap_or_else(|| "unavailable".to_string()),
            });
        }
    };
    compare("kernel", baseline.kernel.clone(), candidate.kernel.clone());
    compare("os", baseline.os_name.clone(), candidate.os_name.clone());
    compare(
        "os version",
        baseline.os_version.clone(),
        candidate.os_version.clone(),
    );
    compare(
        "cpu governor",
        baseline.cpu_governor.clone(),
        candidate.cpu_governor.clone(),
    );
    compare(
        "frequency driver",
        baseline.frequency_driver.clone(),
        candidate.frequency_driver.clone(),
    );
    compare(
        "power source",
        baseline.power_source.clone(),
        candidate.power_source.clone(),
    );
    compare(
        "AC online",
        baseline.ac_online.map(|value| value.to_string()),
        candidate.ac_online.map(|value| value.to_string()),
    );
    compare(
        "battery",
        baseline.battery_percent.map(|value| format!("{value:.1}")),
        candidate.battery_percent.map(|value| format!("{value:.1}")),
    );
    compare(
        "GPU adapter",
        baseline.gpu_adapter.clone(),
        candidate.gpu_adapter.clone(),
    );
    compare(
        "GPU driver",
        baseline.gpu_driver.clone(),
        candidate.gpu_driver.clone(),
    );
    compare(
        "logical processors",
        Some(baseline.logical_processors.to_string()),
        Some(candidate.logical_processors.to_string()),
    );
    compare(
        "total memory",
        Some(baseline.total_memory_bytes.to_string()),
        Some(candidate.total_memory_bytes.to_string()),
    );
    differences
}

fn optional(value: Option<f64>) -> String {
    value.map(|value| format!("{value:.6}")).unwrap_or_default()
}

fn csv(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchmark::Workload;

    fn result(throughput: f64) -> BenchmarkResult {
        let mut result = BenchmarkResult::empty(Workload::CpuInteger, 1);
        result.started_at_ms = 1_000;
        result.operation_unit = "ops".to_string();
        result.throughput_ops_per_sec = Some(throughput);
        result.workload_parameters = Some("duration=100ms".to_string());
        result.adapter_class = Some("cpu".to_string());
        result.repeat_count = Some(3);
        result.throughput_cv = Some(0.02);
        result
    }

    #[test]
    fn comparable_runs_report_relative_throughput() {
        let comparison = compare_benchmarks(&result(100.0), &result(150.0));
        assert!(comparison.compatible);
        assert_eq!(comparison.relative, Some(1.5));
        assert_eq!(comparison.percent, Some(50.0));
        assert!(comparison.incompatibility.is_none());
        assert!(comparison.render_text().contains("1.5000x"));
    }

    #[test]
    fn incompatible_workloads_are_explicit() {
        let mut candidate = result(150.0);
        candidate.threads = 2;
        let comparison = compare_benchmarks(&result(100.0), &candidate);
        assert!(!comparison.compatible);
        assert!(comparison.incompatibility.is_some());
        assert!(comparison.render_text().contains("Not comparable"));
    }

    #[test]
    fn missing_throughput_is_not_zero() {
        let mut candidate = result(150.0);
        candidate.throughput_ops_per_sec = None;
        let comparison = compare_benchmarks(&result(100.0), &candidate);
        assert!(!comparison.compatible);
        assert!(comparison.relative.is_none());
        assert!(
            comparison
                .limitations
                .iter()
                .any(|item| item.contains("throughput"))
        );
    }

    #[test]
    fn environment_differences_are_visible() {
        let baseline = result(100.0);
        let mut candidate = result(100.0);
        candidate.environment.kernel = Some("6.0".to_string());
        candidate.environment.power_source = Some("battery".to_string());
        let comparison = compare_benchmarks(&baseline, &candidate);
        assert!(
            comparison
                .environment_differences
                .iter()
                .any(|difference| difference.field == "power source")
        );
        assert!(
            comparison
                .environment_differences
                .iter()
                .any(|difference| difference.field == "kernel")
        );
        assert!(
            comparison
                .limitations
                .iter()
                .any(|item| item.contains("environment"))
        );
    }

    #[test]
    fn telemetry_summary_keeps_gaps_and_percentiles_exact() {
        let points = vec![
            SeriesPoint {
                at_ms: 0,
                value: Some(1.0),
            },
            SeriesPoint {
                at_ms: 1_000,
                value: None,
            },
            SeriesPoint {
                at_ms: 2_000,
                value: Some(3.0),
            },
            SeriesPoint {
                at_ms: 3_000,
                value: Some(5.0),
            },
        ];
        let summary =
            TelemetryWindowSummary::from_points("m", &points, TimeSelection::new(0, 3_000));
        assert_eq!(summary.statistics.samples, 4);
        assert_eq!(summary.statistics.valid, 3);
        assert_eq!(summary.statistics.missing, 1);
        assert_eq!(summary.statistics.min, Some(1.0));
        assert_eq!(summary.statistics.max, Some(5.0));
        assert_eq!(summary.statistics.p95, Some(5.0));
    }

    #[test]
    fn before_during_after_windows_are_separate() {
        let points: Vec<SeriesPoint> = (0..10)
            .map(|index| SeriesPoint {
                at_ms: index * 1_000,
                value: Some(index as f64),
            })
            .collect();
        let comparison =
            compare_windows("m", &points, TimeSelection::new(4_000, 6_000), 3_000, 3_000);
        let before = comparison.before.unwrap();
        let during = comparison.during.unwrap();
        let after = comparison.after.unwrap();
        assert_eq!(before.statistics.samples, 3);
        assert_eq!(during.statistics.samples, 3);
        assert_eq!(after.statistics.samples, 3);
        assert!(before.statistics.mean < during.statistics.mean);
        assert!(during.statistics.mean < after.statistics.mean);
    }

    #[test]
    fn report_renderers_escape_and_emit_valid_json() {
        let mut comparison = compare_benchmarks(&result(100.0), &result(101.0));
        comparison.workload = "<script>".to_string();
        let html = comparison.render_html();
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>"));
        let csv = comparison.render_csv();
        assert!(csv.starts_with("workload,side"));
        let json = comparison.to_json().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["compatible"], true);
    }
}
