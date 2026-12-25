//! Optional compact monitoring window.
//!
//! It holds only an `Entity<HardwareScopeApp>`: the same sampling engine,
//! database ownership, settings and history as the main window. It never
//! creates a second sampler, storage connection or recording writer.

use gpui::{Context, Entity, IntoElement, ParentElement, Render, Rgba, Styled, Window, div, px};

use hardwarescope::model::Unit;
use hardwarescope::ui_state::select_gpu;

use crate::app::HardwareScopeApp;
use crate::ui::components::tagged_chip;
use crate::ui::theme::Theme;

pub struct CompactWindow {
    app: Entity<HardwareScopeApp>,
}

impl CompactWindow {
    /// The entity shared with the main window (same sampler and state).
    pub(crate) fn shared_app(&self) -> &Entity<HardwareScopeApp> {
        &self.app
    }

    pub fn new(app: Entity<HardwareScopeApp>, cx: &mut Context<Self>) -> Self {
        // Re-render whenever the shared application state changes.
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        Self { app }
    }
}

fn percent(theme: &Theme, value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.1} %"))
        .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
}

fn rate(theme: &Theme, value: Option<f64>) -> String {
    value
        .map(|value| Unit::BytesPerSecond.format(value))
        .unwrap_or_else(|| theme.tr("value.unavailable").to_string())
}

fn compact_row(theme: &Theme, label: &'static str, value: String, color: Rgba) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .text_size(px(10.0))
                .text_color(theme.text_muted)
                .child(label),
        )
        .child(
            div()
                .font_family(theme.mono_font.clone())
                .text_size(px(11.0))
                .text_color(color)
                .child(value),
        )
}

impl Render for CompactWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.shared_app().read(cx);
        let theme = app.theme.clone();
        let (cpu_temperature, _) = app.cpu_temperature();
        let memory = app.memory_percent();
        let (rx, tx) = app.aggregate_network();
        let gpu = select_gpu(&app.snapshot.gpus, app.settings.selected_gpu_id.as_deref());
        let battery = app
            .snapshot
            .batteries
            .first()
            .and_then(|battery| battery.capacity_percent);

        let mut rows = div().flex().flex_col().gap_1();
        if app.settings.compact_metrics.is_empty() {
            rows = rows.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(app.tr("compact.none")),
            );
        }
        for metric in app.settings.compact_metrics.iter().copied() {
            use hardwarescope::config::CompactMetric;
            let (value, color) = match metric {
                CompactMetric::Cpu => (
                    format!(
                        "{} · {}",
                        percent(&theme, app.snapshot.cpu.total_usage_percent),
                        app.temperature_text(cpu_temperature)
                    ),
                    theme.chart_cpu,
                ),
                CompactMetric::Gpu => (
                    format!(
                        "{} · {}",
                        percent(&theme, gpu.and_then(|sample| sample.utilization_percent)),
                        app.temperature_text(gpu.and_then(|sample| sample.temperature_c))
                    ),
                    theme.chart_gpu,
                ),
                CompactMetric::Memory => (percent(&theme, memory), theme.chart_memory),
                CompactMetric::Network => (
                    format!("↓ {} ↑ {}", rate(&theme, rx), rate(&theme, tx)),
                    theme.chart_rx,
                ),
                CompactMetric::Storage => {
                    (percent(&theme, app.storage_utilization()), theme.chart_disk)
                }
                CompactMetric::Battery => (percent(&theme, battery), theme.warning),
            };
            rows = rows.child(compact_row(
                &theme,
                app.tr(metric.label_key()),
                value,
                color,
            ));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.text)
            .font_family(theme.ui_font.clone())
            .p_3()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_1()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("HardwareScope"),
                    )
                    .child(tagged_chip(
                        &theme,
                        theme.tr("chip.close"),
                        "compact-close",
                        false,
                        cx.listener(|_app, _, window, cx| {
                            window.remove_window();
                            cx.notify();
                        }),
                    )),
            )
            .child(rows)
    }
}
