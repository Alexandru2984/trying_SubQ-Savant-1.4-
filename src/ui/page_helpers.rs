//! Presentation helpers shared by workspace pages.
//!
//! These are pure formatting and small row builders; they perform no hardware
//! access.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, px};

use hardwarescope::bench_suite::ComparableRun;
use hardwarescope::benchmark::BenchmarkResult;
use hardwarescope::model::snapshot::ProcessSample;
use hardwarescope::model::{Availability, Unit};
use hardwarescope::storage::MetricSummary;

use crate::app::HardwareScopeApp;
use crate::ui::components::tagged_chip;
use crate::ui::theme::Theme;

pub(crate) fn percent_text(theme: &Theme, value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.1} %"))
        .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
}

pub(crate) fn availability_of(value: Option<f64>) -> Availability {
    if value.is_some() {
        Availability::Available
    } else {
        Availability::Unsupported
    }
}

pub(crate) fn bytes_text(theme: &Theme, value: Option<u64>) -> String {
    value
        .map(|value| Unit::Bytes.format(value as f64))
        .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
}

pub(crate) fn rate_text(theme: &Theme, value: Option<f64>) -> String {
    value
        .map(|value| Unit::BytesPerSecond.format(value))
        .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
}

pub(crate) fn duration_text(seconds: f64) -> String {
    Unit::Seconds.format(seconds)
}

pub(crate) fn app_delete_armed(app: &HardwareScopeApp) -> bool {
    app.view.benchmark_delete_armed
}

pub(crate) fn kv_value(
    theme: &Theme,
    key: impl Into<SharedString>,
    value: String,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_size(px(10.0))
                .text_color(theme.text_faint)
                .child(key.into()),
        )
        .child(
            div()
                .font_family(theme.mono_font.clone())
                .text_size(px(10.5))
                .text_color(theme.text)
                .child(value),
        )
}

pub(crate) fn process_row(
    theme: &Theme,
    process: &ProcessSample,
    index: usize,
    depth: usize,
    pinned: bool,
    cx: &mut Context<HardwareScopeApp>,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .h(px(26.0))
        .pl(px(depth as f32 * 12.0))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .w(px(66.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(10.0))
                .text_color(theme.text_faint)
                .child(process.pid.to_string()),
        )
        .child(
            div()
                .w(px(230.0))
                .min_w_0()
                .text_size(px(11.0))
                .text_color(theme.text)
                .text_ellipsis()
                .child(process.name.clone()),
        )
        .child(
            div()
                .w(px(80.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(10.5))
                .text_color(theme.chart_cpu)
                .child(
                    process
                        .cpu_percent
                        .map(|value| format!("{value:.1} %"))
                        .unwrap_or_else(|| theme.tr("value.unavailable").into()),
                ),
        )
        .child(
            div()
                .w(px(110.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(10.5))
                .text_color(theme.text_muted)
                .child(
                    process
                        .rss_bytes
                        .map(|value| Unit::Bytes.format(value as f64))
                        .unwrap_or_else(|| theme.tr("value.unavailable").into()),
                ),
        )
        .child(
            div()
                .w(px(84.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(
                    process
                        .read_bytes_per_sec
                        .map(|value| Unit::BytesPerSecond.format(value))
                        .unwrap_or_else(|| "-".into()),
                ),
        )
        .child(
            div()
                .w(px(84.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(
                    process
                        .write_bytes_per_sec
                        .map(|value| Unit::BytesPerSecond.format(value))
                        .unwrap_or_else(|| "-".into()),
                ),
        )
        .child(
            div()
                .w(px(90.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(10.0))
                .text_color(theme.text_faint)
                .child(
                    process
                        .threads
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "?".into()),
                ),
        )
        .child(
            div()
                .flex_1()
                .text_size(px(10.0))
                .text_color(theme.text_faint)
                .child(process.state.clone().unwrap_or_default()),
        )
        .child({
            let sample = process.clone();
            tagged_chip(
                theme,
                theme.tr("chip.details"),
                format!("details-{index}"),
                false,
                cx.listener(move |app, _, _, cx| {
                    app.select_process(sample.clone());
                    cx.notify();
                }),
            )
        })
        .child({
            let sample = process.clone();
            tagged_chip(
                theme,
                if pinned {
                    theme.tr("chip.pinned")
                } else {
                    theme.tr("chip.pin")
                },
                format!("pin-{index}"),
                pinned,
                cx.listener(move |app, _, _, cx| {
                    app.toggle_process_pin(sample.clone());
                    cx.notify();
                }),
            )
        })
}

pub(crate) fn comparable_run(result: &BenchmarkResult) -> Option<ComparableRun> {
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

/// Side-by-side statistics for two recordings: label, A, B, delta.
pub(crate) fn comparison_rows(
    theme: &Theme,
    a: Option<&MetricSummary>,
    b: &MetricSummary,
) -> Vec<(&'static str, String, String, String)> {
    let number = |value: Option<f64>| {
        value
            .map(|value| format!("{value:.4}"))
            .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
    };
    let count = |value: Option<u64>| {
        value
            .map(|value| value.to_string())
            .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
    };
    let average_delta = match (a.and_then(|a| a.average), b.average) {
        (Some(before), Some(after)) if before != 0.0 => {
            format!("{:+.1} %", (after - before) / before * 100.0)
        }
        _ => theme.tr("value.unavailable").to_string(),
    };
    vec![
        (
            "history.samples",
            count(a.map(|a| a.samples)),
            count(Some(b.samples)),
            String::new(),
        ),
        (
            "history.valid",
            count(a.map(|a| a.valid)),
            count(Some(b.valid)),
            String::new(),
        ),
        (
            "history.missing",
            count(a.map(|a| a.missing)),
            count(Some(b.missing)),
            String::new(),
        ),
        (
            "common.min",
            number(a.and_then(|a| a.min)),
            number(b.min),
            String::new(),
        ),
        (
            "common.max",
            number(a.and_then(|a| a.max)),
            number(b.max),
            String::new(),
        ),
        (
            "common.avg",
            number(a.and_then(|a| a.average)),
            number(b.average),
            average_delta,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::config::Language;

    fn summary(samples: u64, valid: u64, average: f64) -> MetricSummary {
        MetricSummary {
            metric: "m".to_string(),
            samples,
            valid,
            missing: samples - valid,
            min: Some(1.0),
            max: Some(10.0),
            average: Some(average),
            first_ms: Some(0),
            last_ms: Some(100),
        }
    }

    #[test]
    fn comparison_rows_include_valid_missing_and_delta() {
        let a = summary(10, 8, 5.0);
        let b = summary(20, 18, 7.5);
        let rows = comparison_rows(&Theme::dark(Language::English), Some(&a), &b);
        let find = |label: &str| rows.iter().find(|row| row.0 == label).unwrap();
        assert_eq!(find("history.samples").1, "10");
        assert_eq!(find("history.samples").2, "20");
        assert_eq!(find("history.valid").1, "8");
        assert_eq!(find("history.missing").1, "2");
        assert_eq!(find("history.missing").2, "2");
        assert_eq!(find("common.avg").3, "+50.0 %");
    }

    #[test]
    fn comparison_rows_without_primary_are_explicit() {
        let b = summary(4, 4, 2.0);
        let rows = comparison_rows(&Theme::dark(Language::English), None, &b);
        assert_eq!(rows[0].1, "unavailable");
        assert_eq!(rows[0].2, "4");
        assert_eq!(rows[5].3, "unavailable");
    }
}
