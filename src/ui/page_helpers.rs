//! Presentation helpers shared by workspace pages.
//!
//! These are pure formatting and small row builders; they perform no hardware
//! access.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, px};

use hardwarescope::bench_suite::ComparableRun;
use hardwarescope::benchmark::BenchmarkResult;
use hardwarescope::model::snapshot::ProcessSample;
use hardwarescope::model::{Availability, Unit};

use crate::app::HardwareScopeApp;
use crate::ui::components::tagged_chip;
use crate::ui::theme::Theme;

pub(crate) fn percent_text(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.1} %"))
        .unwrap_or_else(|| "unavailable".to_string())
}

pub(crate) fn availability_of(value: Option<f64>) -> Availability {
    if value.is_some() {
        Availability::Available
    } else {
        Availability::Unsupported
    }
}

pub(crate) fn bytes_text(value: Option<u64>) -> String {
    value
        .map(|value| Unit::Bytes.format(value as f64))
        .unwrap_or_else(|| "unavailable".to_string())
}

pub(crate) fn rate_text(value: Option<f64>) -> String {
    value
        .map(|value| Unit::BytesPerSecond.format(value))
        .unwrap_or_else(|| "unavailable".to_string())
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
    pinned: bool,
    cx: &mut Context<HardwareScopeApp>,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .h(px(26.0))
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
                        .unwrap_or_else(|| "unavailable".into()),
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
                        .unwrap_or_else(|| "unavailable".into()),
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
                if pinned { "PINNED" } else { "PIN" },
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
    Some(ComparableRun {
        workload: result.workload.as_str(),
        workload_version: result.workload_version,
        operation_unit: result.operation_unit.clone(),
        threads: result.threads,
        throughput: result
            .throughput_ops_per_sec
            .or(result.throughput_bytes_per_sec)?,
    })
}
