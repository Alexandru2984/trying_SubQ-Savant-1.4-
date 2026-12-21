//! Workspace pages. Each section is a page inside the single native window.

use std::collections::HashSet;

use gpui::{
    AnyElement, App, Context, ElementInputHandler, FontWeight, IntoElement, ParentElement, Rgba,
    SharedString, Styled, Window, canvas, div, prelude::*, px, uniform_list,
};

use hardwarescope::alerts::AlertRule;
use hardwarescope::bench_suite::compare_runs;
use hardwarescope::benchmark::{BenchmarkResult, Workload};
use hardwarescope::history::SeriesPoint;
use hardwarescope::model::snapshot::{DiskKind, ProcessSample, SensorCategory, SensorReading};
use hardwarescope::model::{Availability, Unit};
use hardwarescope::report::ReportFormat;
use hardwarescope::storage::RecordingState;
use hardwarescope::ui_state::{
    Page, ProcessSort, SensorSort, SessionField, gpu_has_telemetry, select_gpu,
};

use crate::app::{DestinationKind, HardwareScopeApp};
use crate::ui::charts::{ChartSeries, interactive_chart};
use crate::ui::components::*;
use crate::ui::device_tree::{flatten_pci, flatten_usb};
use crate::ui::page_helpers::*;
use crate::ui::theme::Theme;

mod analysis;
mod benchmarks;
mod comparison;
mod derived;
mod diagnostics;
mod firmware;
mod fleet;
mod history_reports_settings;
mod investigation;
mod memory_storage_sensors;
mod monitoring;
mod processes;
mod profiles;
mod storage_system;
mod topology;
mod trends;

impl HardwareScopeApp {
    pub(crate) fn render_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match self.view.page {
            Page::Overview => self.page_overview(theme, cx).into_any_element(),
            Page::Processor => self.page_processor(theme, cx).into_any_element(),
            Page::Graphics => self.page_graphics(theme).into_any_element(),
            Page::Memory => self.page_memory(theme).into_any_element(),
            Page::Motherboard => self.page_motherboard(theme, cx).into_any_element(),
            Page::Topology => self.page_topology(theme, cx).into_any_element(),
            Page::Storage => self.page_storage(theme, cx).into_any_element(),
            Page::Sensors => self.page_sensors(theme, cx).into_any_element(),
            Page::Power => self.page_power(theme, cx).into_any_element(),
            Page::Network => self.page_network(theme).into_any_element(),
            Page::Processes => self.page_processes(theme, cx).into_any_element(),
            Page::System => self.page_system(theme, cx).into_any_element(),
            Page::Benchmarks => self.page_benchmarks(theme, cx).into_any_element(),
            Page::Diagnostics => self.page_diagnostics(theme, cx).into_any_element(),
            Page::Fleet => self.page_fleet(theme, cx).into_any_element(),
            Page::Firmware => self.page_firmware(theme, cx).into_any_element(),
            Page::Profiles => self.page_profiles(theme, cx).into_any_element(),
            Page::Trends => self.page_trends(theme, cx).into_any_element(),
            Page::Comparison => self.page_comparison(theme, cx).into_any_element(),
            Page::Investigation => self.page_investigation(theme, cx).into_any_element(),
            Page::History => self.page_history(theme, cx).into_any_element(),
            Page::Reports => self.page_reports(theme, cx).into_any_element(),
            Page::Settings => self.page_settings(theme, cx).into_any_element(),
        }
    }

    pub(crate) fn panel_with(
        &self,
        theme: &Theme,
        title: &'static str,
        hint: Option<String>,
        body: impl IntoElement,
    ) -> impl IntoElement {
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(card_header(theme, title, hint))
            .child(body)
    }

    fn kv_panel(
        &self,
        theme: &Theme,
        title: &'static str,
        rows: Vec<(&'static str, String, bool)>,
    ) -> impl IntoElement {
        let mut grid = div().flex().flex_wrap().gap_x_6();
        for (key, value, mono) in rows {
            grid = grid.child(
                div()
                    .w(px(280.0))
                    .flex_1()
                    .min_w(px(220.0))
                    .child(kv(theme, key, value, mono)),
            );
        }
        self.panel_with(theme, title, None, grid)
    }

    #[allow(clippy::too_many_arguments)]
    fn chart_card(
        &self,
        theme: &Theme,
        selector: &'static str,
        title: impl Into<SharedString>,
        series: Vec<(Vec<SeriesPoint>, Rgba)>,
        legend: Vec<(&'static str, Rgba)>,
        unit: Unit,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let title = title.into();
        let chart_series: Vec<ChartSeries> = series
            .into_iter()
            .zip(legend.iter())
            .map(|((points, color), (label, _))| ChartSeries::new(*label, points, color, unit))
            .collect();
        let mut legend_row = div().flex().items_center().gap_3();
        for chart in &chart_series {
            legend_row = legend_row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(5.0)).rounded_full().bg(chart.color))
                    .child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(chart.label.clone()),
                    ),
            );
        }
        let key = format!("{selector}:{title}");
        let state = self.view.chart_state(&key);
        let entity = cx.entity();
        let handler_key = key;
        let on_event = move |event, _window: &mut Window, cx: &mut App| {
            entity.update(cx, |app, cx| {
                app.handle_chart_event(&handler_key, event);
                cx.notify();
            });
        };
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_w(px(320.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title(theme, title))
                    .child(legend_row),
            )
            .child(interactive_chart(
                theme,
                selector,
                chart_series,
                110.0,
                state,
                on_event,
            ))
    }

    // ---------------------------------------------------------------- Overview
}
