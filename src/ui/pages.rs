//! Workspace pages. Each section is a page inside the single native window.

use std::collections::HashSet;

use gpui::{
    AnyElement, App, Context, ElementInputHandler, FontWeight, IntoElement, ParentElement, Rgba,
    SharedString, Styled, Window, canvas, div, prelude::*, px, uniform_list,
};

use hardwarescope::alerts::AlertRule;
use hardwarescope::bench_suite::{ComparableRun, compare_runs};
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

fn bytes_text(value: Option<u64>) -> String {
    value
        .map(|value| Unit::Bytes.format(value as f64))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn rate_text(value: Option<f64>) -> String {
    value
        .map(|value| Unit::BytesPerSecond.format(value))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn duration_text(seconds: f64) -> String {
    Unit::Seconds.format(seconds)
}

impl HardwareScopeApp {
    pub(crate) fn render_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match self.view.page {
            Page::Overview => self.page_overview(theme, cx).into_any_element(),
            Page::Processor => self.page_processor(theme, cx).into_any_element(),
            Page::Graphics => self.page_graphics(theme).into_any_element(),
            Page::Memory => self.page_memory(theme).into_any_element(),
            Page::Motherboard => self.page_motherboard(theme, cx).into_any_element(),
            Page::Storage => self.page_storage(theme, cx).into_any_element(),
            Page::Sensors => self.page_sensors(theme, cx).into_any_element(),
            Page::Power => self.page_power(theme).into_any_element(),
            Page::Network => self.page_network(theme).into_any_element(),
            Page::Processes => self.page_processes(theme, cx).into_any_element(),
            Page::System => self.page_system(theme, cx).into_any_element(),
            Page::Benchmarks => self.page_benchmarks(theme, cx).into_any_element(),
            Page::Diagnostics => self.page_diagnostics(theme, cx).into_any_element(),
            Page::History => self.page_history(theme, cx).into_any_element(),
            Page::Reports => self.page_reports(theme, cx).into_any_element(),
            Page::Settings => self.page_settings(theme, cx).into_any_element(),
        }
    }

    fn series(&self, id: &str) -> Vec<SeriesPoint> {
        let window_ms = self.settings.chart_window.seconds() * 1000;
        self.histories
            .get(id)
            .map(|history| {
                history.recent_downsampled(hardwarescope::model::unix_millis(), window_ms, 140)
            })
            .unwrap_or_default()
    }

    pub(crate) fn memory_percent(&self) -> Option<f64> {
        let memory = &self.snapshot.memory;
        if memory.total_bytes == 0 {
            return None;
        }
        memory
            .used_bytes
            .map(|used| used as f64 / memory.total_bytes as f64 * 100.0)
    }

    fn swap_percent(&self) -> Option<f64> {
        let memory = &self.snapshot.memory;
        if memory.swap_total_bytes == 0 {
            return None;
        }
        memory
            .swap_used_bytes
            .map(|used| used as f64 / memory.swap_total_bytes as f64 * 100.0)
    }

    pub(crate) fn cpu_temperature(&self) -> (Option<f64>, Availability) {
        let preferred = ["coretemp", "k10temp", "zenpower", "cpu_thermal", "acpitz"];
        let mut best: Option<&SensorReading> = None;
        for sensor in &self.snapshot.sensors {
            if sensor.category != SensorCategory::Temperature {
                continue;
            }
            let label = sensor.label.to_ascii_lowercase();
            let relevant = preferred.contains(&sensor.chip.as_str())
                || label.contains("package")
                || label.contains("tctl")
                || label.contains("tdie")
                || sensor.label.starts_with("x86_pkg_temp");
            if !relevant {
                continue;
            }
            if best.is_none_or(|current| {
                sensor.value.unwrap_or(f64::MIN) > current.value.unwrap_or(f64::MIN)
            }) {
                best = Some(sensor);
            }
        }
        match best {
            Some(sensor) => (sensor.value, sensor.availability),
            None => (None, Availability::Unsupported),
        }
    }

    pub(crate) fn aggregate_network(&self) -> (Option<f64>, Option<f64>) {
        self.aggregate_network_for(&self.snapshot)
    }

    pub(crate) fn aggregate_network_for(
        &self,
        snapshot: &hardwarescope::model::snapshot::Snapshot,
    ) -> (Option<f64>, Option<f64>) {
        let physical: HashSet<&str> = self
            .inventory
            .network
            .iter()
            .filter(|interface| !interface.virtual_interface && interface.kind != "loopback")
            .map(|interface| interface.name.as_str())
            .collect();
        let (mut rx, mut tx) = (0.0, 0.0);
        let (mut has_rx, mut has_tx) = (false, false);
        for sample in &snapshot.networks {
            if !physical.contains(sample.name.as_str()) {
                continue;
            }
            if let Some(value) = sample.rx_bytes_per_sec {
                rx += value;
                has_rx = true;
            }
            if let Some(value) = sample.tx_bytes_per_sec {
                tx += value;
                has_tx = true;
            }
        }
        (has_rx.then_some(rx), has_tx.then_some(tx))
    }

    pub(crate) fn storage_utilization(&self) -> Option<f64> {
        self.snapshot
            .disks
            .iter()
            .filter_map(|disk| disk.utilization_percent)
            .reduce(f64::max)
    }

    fn uptime_seconds(&self) -> f64 {
        let elapsed = hardwarescope::model::unix_millis()
            .saturating_sub(self.inventory.collected_at_ms) as f64
            / 1000.0;
        self.inventory.uptime_s + elapsed
    }

    fn freshness_text(&self, fresh: bool, sampled_at_ms: Option<u64>) -> String {
        let Some(at) = sampled_at_ms else {
            return self.tr("common.not_sampled").to_string();
        };
        let age_s = hardwarescope::model::unix_millis().saturating_sub(at) / 1000;
        let stale_after = (self.settings.sampling_interval_ms / 1000).max(1) * 3;
        let state = if fresh {
            self.tr("freshness.now")
        } else if age_s > stale_after {
            self.tr("freshness.stale")
        } else {
            self.tr("freshness.pending")
        };
        format!("{state} · {age_s}s")
    }

    pub(crate) fn temperature_text(&self, celsius: Option<f64>) -> String {
        celsius
            .map(|value| {
                format!(
                    "{:.1} {}",
                    self.settings.temperature_unit.convert(value),
                    self.settings.temperature_unit.symbol()
                )
            })
            .unwrap_or_else(|| self.tr("common.unavailable").to_string())
    }

    fn size_text(&self, bytes: u64) -> String {
        match self.settings.data_unit {
            hardwarescope::config::DataUnit::Binary => Unit::Bytes.format(bytes as f64),
            hardwarescope::config::DataUnit::Decimal => {
                hardwarescope::model::units::format_bytes_decimal(bytes as f64)
            }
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

    fn page_overview(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use hardwarescope::config::{DashboardCard, DashboardDensity};

        let gpu = select_gpu(
            &self.snapshot.gpus,
            self.settings.selected_gpu_id.as_deref(),
        );
        let compact = self.settings.dashboard_density == DashboardDensity::Compact;
        let editing = self.view.dashboard_editing;

        let mut ordered = self.settings.dashboard_cards.clone();
        ordered.sort_by_key(|card| u8::from(!self.settings.dashboard_pinned.contains(card)));

        let mut manager = div().flex().flex_col().gap_2();
        if editing {
            let missing: Vec<DashboardCard> = DashboardCard::ALL
                .iter()
                .copied()
                .filter(|card| !self.settings.dashboard_cards.contains(card))
                .collect();
            if !missing.is_empty() {
                manager = manager.child(div().flex().flex_wrap().gap_2().pt_2().children(
                    missing.into_iter().map(|card| {
                        tagged_chip(
                            theme,
                            format!("+ {}", self.tr(card.label_key())),
                            format!("dash-add-{}", card.slug()),
                            false,
                            cx.listener(move |app, _, _, cx| {
                                app.toggle_dashboard_card(card);
                                cx.notify();
                            }),
                        )
                    }),
                ));
            }
            for (index, card) in self.settings.dashboard_cards.iter().copied().enumerate() {
                let pinned = self.settings.dashboard_pinned.contains(&card);
                manager = manager.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(11.0))
                                .text_color(theme.text)
                                .child(self.tr(card.label_key())),
                        )
                        .child(tagged_chip(
                            theme,
                            "PIN",
                            format!("dash-pin-{index}"),
                            pinned,
                            cx.listener(move |app, _, _, cx| {
                                app.toggle_dashboard_pin(card);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            "←",
                            format!("dash-left-{index}"),
                            false,
                            cx.listener(move |app, _, _, cx| {
                                app.move_dashboard_card(card, -1);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            "→",
                            format!("dash-right-{index}"),
                            false,
                            cx.listener(move |app, _, _, cx| {
                                app.move_dashboard_card(card, 1);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            self.tr("settings.remove"),
                            format!("dash-remove-{index}"),
                            false,
                            cx.listener(move |app, _, _, cx| {
                                app.toggle_dashboard_card(card);
                                cx.notify();
                            }),
                        )),
                );
            }
        }

        let mut cards = div()
            .flex()
            .flex_wrap()
            .gap(if compact { px(8.0) } else { px(12.0) });
        for card in &ordered {
            cards = cards.child(self.dashboard_card(*card, theme, compact));
        }
        if ordered.is_empty() {
            cards = cards.child(empty_state(theme, self.tr("overview.no_cards")));
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.overview"),
                self.tr("app.tagline"),
            ))
            .child({
                let mut row = div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(section_title(theme, self.tr("workspace.title")));
                for (index, workspace) in self.settings.workspaces.iter().take(8).enumerate() {
                    row = row.child(tagged_chip(
                        theme,
                        workspace.name.clone(),
                        format!("ws-{index}"),
                        self.settings.active_workspace == index,
                        cx.listener(move |app, _, _, cx| {
                            app.select_workspace(index);
                            cx.notify();
                        }),
                    ));
                }
                row = row
                    .child(tagged_chip(
                        theme,
                        "NEW",
                        "ws-new",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.create_workspace();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "DUP",
                        "ws-dup",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.duplicate_workspace();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "REN",
                        "ws-ren",
                        false,
                        cx.listener(|app, _, window, cx| {
                            app.start_workspace_rename();
                            window.focus(&app.focus_handle, cx);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "DEL",
                        "ws-del",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.delete_workspace();
                            cx.notify();
                        }),
                    ));
                if let Some((_, input)) = &self.view.workspace_rename {
                    let input_entity = cx.entity();
                    let input_focus = self.focus_handle.clone();
                    row = row.child(
                        div()
                            .relative()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(theme.surface_alt)
                            .border_1()
                            .border_color(theme.accent)
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, cx| {
                                        window.handle_input(
                                            &input_focus,
                                            ElementInputHandler::new(bounds, input_entity.clone()),
                                            cx,
                                        );
                                    },
                                )
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full(),
                            )
                            .child(format!("{}▌", input.text)),
                    );
                }
                row
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(chip(
                        theme,
                        if editing {
                            self.tr("overview.done")
                        } else {
                            self.tr("overview.edit_layout")
                        },
                        editing,
                        cx.listener(|app, _, _, cx| {
                            app.toggle_dashboard_editing();
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        self.settings.chart_window.label(),
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.cycle_chart_window();
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        if compact { "COMPACT" } else { "COMFORTABLE" },
                        compact,
                        cx.listener(|app, _, _, cx| {
                            app.cycle_dashboard_density();
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        self.tr("overview.restore_default"),
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.reset_dashboard();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "COMPACT WINDOW",
                        "compact-open",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.open_compact_window(cx);
                            cx.notify();
                        }),
                    )),
            )
            .when(editing, |this| {
                this.child(panel(theme).p_4().child(manager))
            })
            .child(cards)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(self.chart_card(
                        theme,
                        "overview-cpu",
                        self.tr("overview.chart_cpu"),
                        vec![(self.series("cpu.usage.total"), theme.chart_cpu)],
                        vec![("CPU %", theme.chart_cpu)],
                        Unit::Percent,
                        cx,
                    ))
                    .child(self.chart_card(
                        theme,
                        "overview-memory",
                        self.tr("overview.chart_memory"),
                        vec![(self.series("memory.usage.percent"), theme.chart_memory)],
                        vec![("MEM %", theme.chart_memory)],
                        Unit::Percent,
                        cx,
                    )),
            )
            .child(self.chart_card(
                theme,
                "overview-network",
                self.tr("overview.chart_network"),
                vec![
                    (self.series("network.aggregate.rx"), theme.chart_rx),
                    (self.series("network.aggregate.tx"), theme.chart_tx),
                ],
                vec![("RX", theme.chart_rx), ("TX", theme.chart_tx)],
                Unit::BytesPerSecond,
                cx,
            ))
            .child({
                let mut row = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(section_title(theme, self.tr("nav.graphics")));
                if self.snapshot.gpus.is_empty() {
                    row = row.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_faint)
                            .child(self.tr("overview.no_gpu")),
                    );
                }
                for sample in &self.snapshot.gpus {
                    let name = self
                        .inventory
                        .gpus
                        .iter()
                        .find(|info| info.id == sample.id)
                        .map(|info| info.name.clone())
                        .unwrap_or_else(|| sample.id.clone());
                    let active = gpu
                        .map(|selected| selected.id == sample.id)
                        .unwrap_or(false);
                    let id = sample.id.clone();
                    row = row.child(chip(
                        theme,
                        name,
                        active,
                        cx.listener(move |app, _, _, cx| {
                            app.select_gpu(&id);
                            cx.notify();
                        }),
                    ));
                    if !gpu_has_telemetry(sample) {
                        row = row.child(badge(
                            theme,
                            self.tr("gpu.runtime_suspended"),
                            theme.warning,
                        ));
                    }
                }
                row
            })
            .child({
                let mut charts = div().flex().flex_wrap().gap_3();
                for sample in self.snapshot.gpus.iter().take(4) {
                    let name = self
                        .inventory
                        .gpus
                        .iter()
                        .find(|info| info.id == sample.id)
                        .map(|info| info.name.clone())
                        .unwrap_or_else(|| sample.id.clone());
                    charts = charts.child(self.chart_card(
                        theme,
                        "overview-gpu",
                        name,
                        vec![(
                            self.series(&format!("gpu.{}.utilization", sample.id)),
                            theme.chart_gpu,
                        )],
                        vec![("GPU %", theme.chart_gpu)],
                        Unit::Percent,
                        cx,
                    ));
                }
                charts
            })
            .child(self.hardware_summary(theme))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("overview.unavailable_hint")),
            )
    }

    fn dashboard_card(
        &self,
        card: hardwarescope::config::DashboardCard,
        theme: &Theme,
        compact: bool,
    ) -> AnyElement {
        use hardwarescope::config::DashboardCard;

        let gpu = select_gpu(
            &self.snapshot.gpus,
            self.settings.selected_gpu_id.as_deref(),
        );
        let (rx, tx) = self.aggregate_network();
        let (label, value, availability, accent) = match card {
            DashboardCard::CpuUsage => (
                self.tr("overview.cpu_usage"),
                percent_text(self.snapshot.cpu.total_usage_percent),
                availability_of(self.snapshot.cpu.total_usage_percent),
                theme.chart_cpu,
            ),
            DashboardCard::CpuTemperature => {
                let (temperature, state) = self.cpu_temperature();
                (
                    self.tr("overview.cpu_temperature"),
                    self.temperature_text(temperature),
                    state,
                    theme.danger,
                )
            }
            DashboardCard::CpuFrequency => {
                let frequency = self.snapshot.cpu.average_frequency_hz;
                (
                    self.tr("overview.cpu_frequency"),
                    frequency
                        .map(|value| Unit::Hertz.format(value))
                        .unwrap_or_else(|| self.tr("common.unavailable").to_string()),
                    availability_of(frequency),
                    theme.chart_cpu,
                )
            }
            DashboardCard::MemoryUsage => (
                self.tr("overview.memory_usage"),
                percent_text(self.memory_percent()),
                availability_of(self.memory_percent()),
                theme.chart_memory,
            ),
            DashboardCard::SwapUsage => (
                self.tr("overview.swap_usage"),
                percent_text(self.swap_percent()),
                availability_of(self.swap_percent()),
                theme.chart_memory,
            ),
            DashboardCard::GpuUsage => {
                let value = gpu.and_then(|sample| sample.utilization_percent);
                (
                    self.tr("overview.gpu_usage"),
                    percent_text(value),
                    availability_of(value),
                    theme.chart_gpu,
                )
            }
            DashboardCard::GpuTemperature => {
                let value = gpu.and_then(|sample| sample.temperature_c);
                (
                    self.tr("overview.gpu_temperature"),
                    self.temperature_text(value),
                    availability_of(value),
                    theme.chart_gpu,
                )
            }
            DashboardCard::GpuPower => {
                let value = gpu.and_then(|sample| sample.power_watts);
                (
                    self.tr("overview.gpu_power"),
                    value
                        .map(|value| Unit::Watts.format(value))
                        .unwrap_or_else(|| self.tr("common.unavailable").to_string()),
                    availability_of(value),
                    theme.chart_gpu,
                )
            }
            DashboardCard::Network => (
                self.tr("overview.network"),
                format!("RX {} · TX {}", rate_text(rx), rate_text(tx)),
                availability_of(rx.or(tx)),
                theme.chart_rx,
            ),
            DashboardCard::StorageActivity => {
                let value = self.storage_utilization();
                (
                    self.tr("overview.storage_activity"),
                    percent_text(value),
                    availability_of(value),
                    theme.chart_disk,
                )
            }
            DashboardCard::Battery => {
                let value = self
                    .snapshot
                    .batteries
                    .first()
                    .and_then(|battery| battery.capacity_percent);
                (
                    self.tr("overview.battery"),
                    value
                        .map(|value| format!("{value:.0} %"))
                        .unwrap_or_else(|| self.tr("common.unavailable").to_string()),
                    availability_of(value),
                    theme.warning,
                )
            }
            DashboardCard::Uptime => (
                self.tr("overview.uptime"),
                duration_text(self.uptime_seconds()),
                Availability::Available,
                theme.success,
            ),
        };
        stat_card(theme, label, value, availability, accent, compact).into_any_element()
    }

    fn hardware_summary(&self, theme: &Theme) -> impl IntoElement {
        let cpu = &self.inventory.cpu;
        let gpu_names = if self.inventory.gpus.is_empty() {
            self.tr("overview.no_gpu").to_string()
        } else {
            self.inventory
                .gpus
                .iter()
                .map(|gpu| gpu.name.clone())
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let storage_devices: Vec<_> = self
            .inventory
            .disks
            .iter()
            .filter(|disk| disk.kind == DiskKind::Physical)
            .collect();
        let storage_capacity: u64 = storage_devices
            .iter()
            .filter_map(|disk| disk.size_bytes)
            .sum();
        let physical_interfaces: Vec<&str> = self
            .inventory
            .network
            .iter()
            .filter(|interface| !interface.virtual_interface)
            .map(|interface| interface.name.as_str())
            .collect();
        let drivers: Vec<String> = self
            .inventory
            .gpus
            .iter()
            .filter_map(|gpu| gpu.driver.clone())
            .collect();
        let mut sensor_chips = self.inventory.sensor_chips.clone();
        sensor_chips.sort();
        sensor_chips.dedup();
        sensor_chips.truncate(3);
        let entries = [
            (
                self.tr("nav.processor"),
                cpu.model_name
                    .clone()
                    .unwrap_or_else(|| "unavailable".to_string()),
                format!(
                    "{} cores · {} threads",
                    cpu.physical_cores, cpu.logical_processors
                ),
            ),
            (
                self.tr("nav.memory"),
                self.size_text(self.inventory.total_memory_bytes),
                format!(
                    "{} available · swap {}",
                    self.size_text(self.snapshot.memory.available_bytes.unwrap_or(0)),
                    self.size_text(self.snapshot.memory.swap_total_bytes)
                ),
            ),
            (
                self.tr("nav.graphics"),
                gpu_names,
                if drivers.is_empty() {
                    format!("{} adapters", self.inventory.gpus.len())
                } else {
                    format!(
                        "{} adapters · {}",
                        self.inventory.gpus.len(),
                        drivers.join(", ")
                    )
                },
            ),
            (
                self.tr("nav.storage"),
                format!("{} physical devices", storage_devices.len()),
                self.size_text(storage_capacity),
            ),
            (
                self.tr("nav.network"),
                format!("{} physical interfaces", physical_interfaces.len()),
                if physical_interfaces.is_empty() {
                    "unavailable".to_string()
                } else {
                    physical_interfaces.join(", ")
                },
            ),
            (
                self.tr("nav.sensors"),
                format!("{} hwmon chips", self.inventory.sensor_chips.len()),
                sensor_chips.join(", "),
            ),
            (
                self.tr("nav.motherboard"),
                self.inventory
                    .dmi
                    .board_name
                    .clone()
                    .unwrap_or_else(|| "unavailable".to_string()),
                self.inventory
                    .dmi
                    .bios_version
                    .clone()
                    .unwrap_or_else(|| "unavailable".to_string()),
            ),
        ];
        let mut grid = div().flex().flex_wrap().gap_3();
        for (label, value, detail) in entries {
            grid = grid.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .flex_1()
                    .min_w(px(220.0))
                    .bg(theme.surface_alt)
                    .rounded_md()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(value),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_muted)
                            .text_ellipsis()
                            .child(detail),
                    ),
            );
        }
        self.panel_with(theme, self.tr("overview.hardware_summary"), None, grid)
    }

    // --------------------------------------------------------------- Processor

    fn page_processor(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let cpu = &self.inventory.cpu;
        let rows = vec![
            (
                self.tr("cpu.model"),
                cpu.model_name
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                self.tr("cpu.vendor"),
                cpu.vendor.clone().unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (self.tr("cpu.architecture"), cpu.architecture.clone(), true),
            (
                self.tr("cpu.family"),
                cpu.family.clone().unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.model_id"),
                cpu.model.clone().unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.stepping"),
                cpu.stepping.clone().unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.microcode"),
                cpu.microcode
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.packages"),
                cpu.physical_packages.to_string(),
                false,
            ),
            (self.tr("cpu.cores"), cpu.physical_cores.to_string(), false),
            (
                self.tr("cpu.logical_processors"),
                cpu.logical_processors.to_string(),
                false,
            ),
            (
                self.tr("cpu.threads_per_core"),
                cpu.threads_per_core.to_string(),
                false,
            ),
            (
                self.tr("cpu.numa_nodes"),
                if cpu.numa_nodes.is_empty() {
                    "unavailable".into()
                } else {
                    cpu.numa_nodes
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                },
                true,
            ),
            (
                self.tr("cpu.frequency_driver"),
                cpu.frequency_driver
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.governor"),
                cpu.governor.clone().unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.min_frequency"),
                cpu.min_frequency_hz
                    .map(|v| Unit::Hertz.format(v))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.max_frequency"),
                cpu.max_frequency_hz
                    .map(|v| Unit::Hertz.format(v))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                self.tr("cpu.virtualization"),
                if cpu.virtualization_supported {
                    "yes".into()
                } else {
                    "unavailable".into()
                },
                false,
            ),
        ];
        let cache_rows = if cpu.caches.is_empty() {
            empty_state(theme, "No cache hierarchy reported").into_any_element()
        } else {
            let mut list = div().flex().flex_col();
            for cache in &cpu.caches {
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .w(px(70.0))
                                .font_family(theme.mono_font.clone())
                                .text_size(px(11.0))
                                .text_color(theme.accent)
                                .child(format!("L{}-{}", cache.level, cache.kind)),
                        )
                        .child(
                            div()
                                .w(px(100.0))
                                .font_family(theme.mono_font.clone())
                                .text_size(px(11.0))
                                .text_color(theme.text)
                                .child(
                                    cache
                                        .size_bytes
                                        .map(|size| Unit::Bytes.format(size as f64))
                                        .unwrap_or_else(|| "unavailable".into()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_faint)
                                .child(format!(
                                    "shared: {}",
                                    cache
                                        .shared_cpu_list
                                        .clone()
                                        .unwrap_or_else(|| "unavailable".into())
                                )),
                        ),
                );
            }
            list.into_any_element()
        };

        let mut cores = div().flex().flex_col().gap_2();
        for core in &self.snapshot.cpu.per_core {
            let value = core.usage_percent;
            cores = cores.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(64.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(format!("CPU {}", core.id)),
                    )
                    .child(div().flex_1().child(bar(
                        theme,
                        value.map(|value| value / 100.0),
                        theme.chart_cpu,
                    )))
                    .child(
                        div()
                            .w(px(64.0))
                            .text_right()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(percent_text(value)),
                    )
                    .child(
                        div()
                            .w(px(80.0))
                            .text_right()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(
                                core.frequency_hz
                                    .map(|v| Unit::Hertz.format(v))
                                    .unwrap_or_default(),
                            ),
                    ),
            );
        }

        let flags = if cpu.flags.is_empty() {
            "unavailable".to_string()
        } else {
            format!(
                "{} ({} total)",
                cpu.flags
                    .iter()
                    .take(48)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · "),
                cpu.flags.len()
            )
        };
        let load = &self.snapshot.cpu.load_average;

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.processor"),
                self.tr("cpu.average_frequency_note"),
            ))
            .child(self.kv_panel(theme, "cpu.model", rows))
            .child(self.cpu_topology_panel(theme, cx))
            .child(self.cpu_idle_panel(theme))
            .child(self.cpu_throttle_panel(theme))
            .child(self.cpu_vulnerability_panel(theme))
            .child(self.cpu_thermal_panel(theme))
            .child(self.panel_with(theme, "cpu.cache", None, cache_rows))
            .child(self.panel_with(
                theme,
                "cpu.per_core",
                Some(format!(
                    "avg {}",
                    percent_text(self.snapshot.cpu.total_usage_percent)
                )),
                cores,
            ))
            .child(
                self.panel_with(
                    theme,
                    "cpu.load_average",
                    None,
                    div()
                        .flex()
                        .gap_6()
                        .child(kv_value(theme, "1 min", format!("{:.2}", load.one)))
                        .child(kv_value(theme, "5 min", format!("{:.2}", load.five)))
                        .child(kv_value(theme, "15 min", format!("{:.2}", load.fifteen)))
                        .child(kv_value(
                            theme,
                            "runnable",
                            load.runnable
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            "threads",
                            load.total_threads
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "unavailable".into()),
                        )),
                ),
            )
            .child(
                self.panel_with(
                    theme,
                    "cpu.flags",
                    None,
                    div()
                        .font_family(theme.mono_font.clone())
                        .text_size(px(10.0))
                        .text_color(theme.text_muted)
                        .child(flags),
                ),
            )
    }

    // ---------------------------------------------------------------- Graphics

    fn page_graphics(&self, theme: &Theme) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_4();
        if self.inventory.gpus.is_empty() {
            list = list.child(empty_state(theme, self.tr("gpu.no_adapters")));
        }
        for gpu in &self.inventory.gpus {
            let sample = self.snapshot.gpus.iter().find(|sample| sample.id == gpu.id);
            let rows = vec![
                (
                    "gpu.driver",
                    gpu.driver.clone().unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.driver_version",
                    gpu.driver_version
                        .clone()
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.dedicated_memory",
                    bytes_text(gpu.dedicated_memory_bytes),
                    false,
                ),
                (
                    "gpu.shared_memory",
                    bytes_text(gpu.shared_memory_bytes),
                    false,
                ),
                (
                    "gpu.pcie_link",
                    gpu.pcie_link
                        .clone()
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.performance_state",
                    sample
                        .and_then(|s| s.performance_state.clone())
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.graphics_clock",
                    sample
                        .and_then(|s| s.graphics_clock_hz)
                        .map(|v| Unit::Hertz.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.memory_clock",
                    sample
                        .and_then(|s| s.memory_clock_hz)
                        .map(|v| Unit::Hertz.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.temperature",
                    self.temperature_text(sample.and_then(|s| s.temperature_c)),
                    false,
                ),
                (
                    "gpu.hotspot",
                    self.temperature_text(sample.and_then(|s| s.hotspot_c)),
                    false,
                ),
                (
                    "gpu.memory_temperature",
                    self.temperature_text(sample.and_then(|s| s.memory_temperature_c)),
                    false,
                ),
                (
                    "gpu.power",
                    sample
                        .and_then(|s| s.power_watts)
                        .map(|v| Unit::Watts.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.fan",
                    sample
                        .and_then(|s| s.fan_rpm)
                        .map(|v| Unit::Rpm.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "gpu.vram",
                    sample
                        .and_then(|s| s.vram_used_bytes.zip(s.vram_total_bytes))
                        .map(|(used, total)| {
                            format!("{} / {}", bytes_text(Some(used)), bytes_text(Some(total)))
                        })
                        .unwrap_or_else(|| "unavailable".into()),
                    false,
                ),
            ];
            let utilization = sample.and_then(|s| s.utilization_percent);
            let memory_utilization = sample.and_then(|s| s.memory_utilization_percent);
            list = list.child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(gpu.name.clone()),
                                    )
                                    .child(badge(theme, gpu.vendor.as_str(), theme.accent)),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme.text_faint)
                                    .child(gpu.id.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_5()
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child("GPU")
                                            .child(percent_text(utilization)),
                                    )
                                    .child(bar(
                                        theme,
                                        utilization.map(|v| v / 100.0),
                                        theme.chart_gpu,
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child("MEM")
                                            .child(percent_text(memory_utilization)),
                                    )
                                    .child(bar(
                                        theme,
                                        memory_utilization.map(|v| v / 100.0),
                                        theme.chart_memory,
                                    )),
                            ),
                    )
                    .child(self.kv_panel_inner(theme, rows)),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.graphics"),
                self.tr("gpu.wake_policy_note"),
            ))
            .child(div().flex().items_center().gap_2().child(badge(
                theme,
                self.freshness_text(self.snapshot.gpu_fresh, self.snapshot.gpu_sampled_at_ms),
                if self.snapshot.gpu_fresh {
                    theme.success
                } else {
                    theme.warning
                },
            )))
            .child(list)
    }

    fn history_analysis_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let analysis = &self.analysis;
        let session = analysis.session_id.unwrap_or(0);
        let mut metric_chips = div().flex().flex_wrap().gap_2();
        for metric in &analysis.metrics {
            let value = metric.clone();
            metric_chips = metric_chips.child(chip(
                theme,
                metric.clone(),
                analysis.selected_metric.as_deref() == Some(metric.as_str()),
                cx.listener(move |app, _, _, cx| {
                    app.select_history_metric(value.clone());
                    cx.notify();
                }),
            ));
        }
        if analysis.metrics.is_empty() {
            metric_chips = metric_chips.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("history.no_metrics")),
            );
        }

        let compare = analysis.compare_session_id;
        let title = format!(
            "#{session}{} · {}",
            compare
                .map(|other| format!(" vs #{other}"))
                .unwrap_or_default(),
            analysis
                .selected_metric
                .clone()
                .unwrap_or_else(|| self.tr("history.no_metric_selected").to_string())
        );
        let mut chart_series = Vec::new();
        let mut legend = Vec::new();
        if !analysis.series.is_empty() {
            chart_series.push((analysis.series.clone(), theme.accent));
            legend.push(("A", theme.accent));
        }
        if !analysis.compare_series.is_empty() {
            chart_series.push((analysis.compare_series.clone(), theme.warning));
            legend.push(("B", theme.warning));
        }

        let mut comparison_choices = div().flex().flex_wrap().gap_2();
        for row in self
            .sessions
            .iter()
            .filter(|row| Some(row.id) != analysis.session_id)
            .take(8)
        {
            let id = row.id;
            comparison_choices = comparison_choices.child(tagged_chip(
                theme,
                format!("#{id} {}", row.label),
                format!("cmp-{id}"),
                compare == Some(id),
                cx.listener(move |app, _, _, cx| {
                    app.compare_recording(id);
                    cx.notify();
                }),
            ));
        }
        if compare.is_some() {
            comparison_choices = comparison_choices.child(tagged_chip(
                theme,
                self.tr("history.stop_compare"),
                "cmp-stop".to_string(),
                false,
                cx.listener(|app, _, _, cx| {
                    app.stop_comparing();
                    cx.notify();
                }),
            ));
        }

        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(section_title(theme, format!("Recording #{session}")))
                            .when(analysis.loading, |this| {
                                this.child(badge(theme, self.tr("common.loading"), theme.accent))
                            }),
                    )
                    .child(tagged_chip(
                        theme,
                        "CLOSE",
                        "history-analysis-close".to_string(),
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.close_recording();
                            cx.notify();
                        }),
                    )),
            )
            .when_some(analysis.error.clone(), |this, error| {
                this.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .child(metric_chips)
            .when(!chart_series.is_empty(), |this| {
                this.child(self.chart_card(
                    theme,
                    "history-analysis",
                    title,
                    chart_series,
                    legend,
                    Unit::Count,
                    cx,
                ))
            })
            .when_some(analysis.summary.clone(), |this, summary| {
                this.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .child(kv_value(
                            theme,
                            self.tr("history.samples"),
                            summary.samples.to_string(),
                        ))
                        .child(kv_value(theme, "valid", summary.valid.to_string()))
                        .child(kv_value(theme, "missing", summary.missing.to_string()))
                        .child(kv_value(
                            theme,
                            self.tr("common.min"),
                            summary
                                .min
                                .map(|v| Unit::Count.format(v))
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("common.max"),
                            summary
                                .max
                                .map(|v| Unit::Count.format(v))
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("common.avg"),
                            summary
                                .average
                                .map(|v| format!("{v:.4}"))
                                .unwrap_or_else(|| "unavailable".into()),
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(section_title(theme, self.tr("history.compare")))
                    .child(comparison_choices)
                    .when(
                        analysis.compare_session_id.is_some() && analysis.selected_metric.is_some(),
                        |this| {
                            this.child(tagged_chip(
                                theme,
                                "CSV",
                                "history-export-csv",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.export_comparison(ReportFormat::Csv);
                                    cx.notify();
                                }),
                            ))
                            .child(tagged_chip(
                                theme,
                                "JSON",
                                "history-export-json",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.export_comparison(ReportFormat::Json);
                                    cx.notify();
                                }),
                            ))
                            .child(tagged_chip(
                                theme,
                                "HTML",
                                "history-export-html",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.export_comparison(ReportFormat::Html);
                                    cx.notify();
                                }),
                            ))
                        },
                    ),
            )
            .when_some(analysis.compare_summary.clone(), |this, summary| {
                this.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .child(kv_value(theme, "B samples", summary.samples.to_string()))
                        .child(kv_value(
                            theme,
                            "B min",
                            summary
                                .min
                                .map(|v| format!("{v:.4}"))
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            "B max",
                            summary
                                .max
                                .map(|v| format!("{v:.4}"))
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            "B avg",
                            summary
                                .average
                                .map(|v| format!("{v:.4}"))
                                .unwrap_or_else(|| "unavailable".into()),
                        )),
                )
            })
    }

    pub(crate) fn command_palette(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let commands = self.filtered_commands();
        let selected = self
            .view
            .command_index
            .min(commands.len().saturating_sub(1));
        let mut list = div().flex().flex_col().gap_1();
        for (index, command) in commands.iter().take(8).enumerate() {
            let action = command.action;
            list = list.child(
                div()
                    .id(SharedString::from(format!("command-{index}")))
                    .debug_selector(move || format!("command-{index}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if index == selected {
                        theme.accent_soft
                    } else {
                        theme.surface
                    })
                    .text_size(px(11.5))
                    .text_color(if index == selected {
                        theme.accent
                    } else {
                        theme.text
                    })
                    .hover(move |this| this.bg(theme.surface_hover))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.execute_palette_action(action);
                        cx.notify();
                    }))
                    .child(command.label.clone()),
            );
        }
        let query = self.view.command_query.clone();
        panel(theme)
            .mx_4()
            .mt_0()
            .mb_4()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.surface_alt)
                    .border_1()
                    .border_color(theme.accent)
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(11.0))
                            .text_color(theme.text_faint)
                            .child(">"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(11.5))
                            .text_color(if query.is_empty() {
                                theme.text_faint
                            } else {
                                theme.text
                            })
                            .child(if query.is_empty() {
                                self.tr("common.search").to_string()
                            } else {
                                format!("{query}▌")
                            }),
                    ),
            )
            .child(list)
            .when(commands.is_empty(), |this| {
                this.child(empty_state(theme, "No matching commands"))
            })
    }

    fn storage_health_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = div().flex().flex_col();
        for disk in self
            .inventory
            .disks
            .iter()
            .filter(|disk| {
                matches!(
                    disk.kind,
                    DiskKind::Physical | DiskKind::DeviceMapper | DiskKind::SoftwareRaid
                )
            })
            .take(16)
        {
            let name = disk.name.clone();
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(11.0))
                            .text_color(theme.text)
                            .child(disk.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .text_ellipsis()
                            .child(disk.model.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(match self.smart.get(&disk.name) {
                                Some(data) => {
                                    format!("{} · {}", data.availability.as_str(), data.source)
                                }
                                None => self.tr("smart.no_data").to_string(),
                            }),
                    )
                    .child(action_button(
                        theme,
                        self.tr("smart.query"),
                        cx.listener(move |app, _, _, cx| {
                            app.query_smart(name.clone());
                            cx.notify();
                        }),
                    )),
            );
            if let Some(data) = self.smart.get(&disk.name) {
                rows = rows.child(self.smart_table(theme, data));
            }
        }
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(card_header(
                theme,
                "smart.title",
                Some(self.tr("smart.note").to_string()),
            ))
            .child(rows)
    }

    fn smart_table(
        &self,
        theme: &Theme,
        data: &hardwarescope::model::devices::SmartData,
    ) -> impl IntoElement {
        let age = hardwarescope::model::unix_millis().saturating_sub(data.queried_at_ms) / 1000;
        let rows = vec![
            (
                "smart.health",
                data.health_passed
                    .map(|passed| {
                        if passed {
                            self.tr("smart.passed").to_string()
                        } else {
                            self.tr("smart.failed").to_string()
                        }
                    })
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "smart.temperature",
                self.temperature_text(data.temperature_c),
                true,
            ),
            (
                "smart.power_on_hours",
                data.power_on_hours
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.power_cycles",
                data.power_cycles
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.unsafe_shutdowns",
                data.unsafe_shutdowns
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.media_errors",
                data.media_errors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.error_log",
                data.error_log_entries
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.critical_warning",
                data.critical_warning
                    .map(|v| format!("0x{v:02x}"))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.available_spare",
                data.available_spare_percent
                    .map(|v| format!("{v:.0} %"))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.spare_threshold",
                data.available_spare_threshold_percent
                    .map(|v| format!("{v:.0} %"))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.percentage_used",
                data.percentage_used
                    .map(|v| format!("{v:.0} %"))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.host_read",
                data.host_read_bytes
                    .map(|v| Unit::Bytes.format(v as f64))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.host_written",
                data.host_written_bytes
                    .map(|v| Unit::Bytes.format(v as f64))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.reallocated",
                data.reallocated_sectors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.pending",
                data.pending_sectors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.uncorrectable",
                data.uncorrectable_sectors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "smart.crc_errors",
                data.interface_crc_errors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
        ];
        let mut attributes = div().flex().flex_col();
        for attribute in data.attributes.iter().take(12) {
            attributes = attributes.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_0p5()
                    .child(
                        div()
                            .w(px(34.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(attribute.id.to_string()),
                    )
                    .child(
                        div()
                            .w(px(200.0))
                            .min_w_0()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .text_ellipsis()
                            .child(attribute.name.clone()),
                    )
                    .child(
                        div()
                            .w(px(70.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text)
                            .child(attribute.raw.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(9.0))
                            .text_color(if attribute.failing {
                                theme.danger
                            } else {
                                theme.text_faint
                            })
                            .child(if attribute.failing {
                                self.tr("smart.failed").to_string()
                            } else {
                                String::new()
                            }),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title(theme, self.tr("smart.title")))
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{age}s ago · {} · {}",
                                self.tr("smart.last_query"),
                                data.source
                            )),
                    ),
            )
            .child(self.kv_panel_inner(theme, rows))
            .when(!data.attributes.is_empty(), |this| {
                this.child(section_title(theme, self.tr("smart.attributes")))
                    .child(attributes)
            })
            .when_some(data.error.clone(), |this, error| {
                this.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .when(!data.notes.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.text_faint)
                        .child(data.notes.join(" · ")),
                )
            })
    }

    fn recording_metric_config(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use std::collections::BTreeMap;

        let available: Vec<String> = hardwarescope::metrics::flatten_snapshot(
            &self.snapshot,
            hardwarescope::model::unix_millis(),
        )
        .into_iter()
        .map(|metric| metric.id)
        .collect();
        let mut by_category: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for metric in available {
            let category = metric.split('.').next().unwrap_or("other").to_string();
            by_category.entry(category).or_default().push(metric);
        }
        let record_all = self.settings.recording_record_all;
        let selected = self.settings.recording_metrics.len();

        let mut body = div().flex().flex_col().gap_2();
        for (category, metrics) in by_category {
            let all_selected = metrics
                .iter()
                .all(|metric| record_all || self.settings.recording_metrics.contains(metric));
            let category_metrics = metrics.clone();
            let mut row = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1()
                .child(tagged_chip(
                    theme,
                    category.clone(),
                    format!("cat-{category}"),
                    all_selected,
                    cx.listener(move |app, _, _, cx| {
                        app.toggle_recording_category(category_metrics.clone());
                        cx.notify();
                    }),
                ));
            for metric in metrics.iter().take(8) {
                let value = metric.clone();
                let short = metric.rsplit('.').next().unwrap_or(metric).to_string();
                row = row.child(tagged_chip(
                    theme,
                    short,
                    format!("metric-{metric}"),
                    record_all || self.settings.recording_metrics.contains(metric),
                    cx.listener(move |app, _, _, cx| {
                        app.toggle_recording_metric(value.clone());
                        cx.notify();
                    }),
                ));
            }
            body = body.child(row);
        }
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title(theme, self.tr("history.metrics_to_record")))
                    .child(tagged_chip(
                        theme,
                        self.tr("common.all"),
                        "rec-all",
                        record_all,
                        cx.listener(|app, _, _, cx| {
                            app.toggle_recording_all();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} ({selected})",
                                self.tr("history.selected_metrics")
                            )),
                    ),
            )
            .child(body)
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("history.selection_note")),
            )
    }

    pub(crate) fn kv_panel_inner(
        &self,
        theme: &Theme,
        rows: Vec<(&'static str, String, bool)>,
    ) -> impl IntoElement {
        let mut grid = div().flex().flex_wrap().gap_x_6();
        for (key, value, mono) in rows {
            grid = grid.child(
                div()
                    .w(px(260.0))
                    .flex_1()
                    .min_w(px(210.0))
                    .child(kv(theme, key, value, mono)),
            );
        }
        grid
    }

    // ------------------------------------------------------------------ Memory

    fn page_memory(&self, theme: &Theme) -> impl IntoElement {
        let memory = &self.snapshot.memory;
        let percent = self.memory_percent();
        let rows = vec![
            ("memory.total", self.size_text(memory.total_bytes), false),
            (
                "memory.available",
                bytes_text(memory.available_bytes),
                false,
            ),
            ("memory.used", bytes_text(memory.used_bytes), false),
            ("memory.free", bytes_text(memory.free_bytes), false),
            ("memory.cached", bytes_text(memory.cached_bytes), false),
            ("memory.buffers", bytes_text(memory.buffers_bytes), false),
            ("memory.shared", bytes_text(memory.shared_bytes), false),
            (
                "memory.reclaimable",
                bytes_text(memory.reclaimable_bytes),
                false,
            ),
            (
                "memory.swap_total",
                self.size_text(memory.swap_total_bytes),
                false,
            ),
            (
                "memory.swap_used",
                bytes_text(memory.swap_used_bytes),
                false,
            ),
            (
                "memory.swap_activity",
                format!(
                    "in {} · out {}",
                    rate_text(memory.swap_in_bytes_per_sec),
                    rate_text(memory.swap_out_bytes_per_sec)
                ),
                true,
            ),
            (
                "memory.pressure_some",
                memory
                    .pressure_some_avg10
                    .map(|v| format!("{v:.2} %"))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "memory.pressure_full",
                memory
                    .pressure_full_avg10
                    .map(|v| format!("{v:.2} %"))
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "memory.anonymous",
                bytes_text(memory.anonymous_bytes),
                false,
            ),
            ("memory.slab", bytes_text(memory.slab_bytes), false),
            (
                "memory.hugepages",
                format!(
                    "{} / {} free · {}",
                    memory
                        .hugepages_total
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unavailable".into()),
                    memory
                        .hugepages_free
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unavailable".into()),
                    bytes_text(memory.hugepage_size_bytes)
                ),
                true,
            ),
            (
                "memory.faults",
                format!(
                    "{} / {}",
                    memory
                        .minor_faults_per_sec
                        .map(|v| format!("{v:.0}"))
                        .unwrap_or_else(|| "unavailable".into()),
                    memory
                        .major_faults_per_sec
                        .map(|v| format!("{v:.1}"))
                        .unwrap_or_else(|| "unavailable".into())
                ),
                true,
            ),
            (
                "memory.zswap",
                memory
                    .zswap_enabled
                    .map(|enabled| if enabled { "enabled" } else { "disabled" })
                    .unwrap_or("unavailable")
                    .to_string(),
                false,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.memory"),
                self.tr("memory.available_definition"),
            ))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(section_title(theme, "Physical memory"))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(percent_text(percent)),
                            ),
                    )
                    .child(bar(theme, percent.map(|v| v / 100.0), theme.chart_memory))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(section_title(theme, "Swap"))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(percent_text(self.swap_percent())),
                            ),
                    )
                    .child(bar(
                        theme,
                        self.swap_percent().map(|v| v / 100.0),
                        theme.warning,
                    )),
            )
            .child(self.kv_panel(theme, "memory.total", rows))
            .child(self.panel_with(theme, "memory.zram", None, {
                let mut list = div().flex().flex_col();
                if memory.zram_devices.is_empty() {
                    list = list.child(empty_state(theme, self.tr("common.unsupported")));
                }
                for device in &memory.zram_devices {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .w(px(80.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.accent)
                                    .child(device.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(format!("disk {}", bytes_text(device.disksize_bytes))),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(format!("orig {}", bytes_text(device.original_bytes))),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(format!(
                                        "compr {}",
                                        bytes_text(device.compressed_bytes)
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme.text_faint)
                                    .child(format!("mem {}", bytes_text(device.memory_used_bytes))),
                            ),
                    );
                }
                list
            }))
            .child(self.panel_with(theme, "memory.numa", None, {
                let mut list = div().flex().flex_col();
                if memory.numa_nodes.is_empty() {
                    list = list.child(empty_state(theme, self.tr("common.unsupported")));
                }
                for node in &memory.numa_nodes {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .w(px(80.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.accent)
                                    .child(format!("node{}", node.node)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text)
                                    .child(format!("{} total", bytes_text(Some(node.total_bytes)))),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child(format!("{} free", bytes_text(Some(node.free_bytes)))),
                            ),
                    );
                }
                list
            }))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("memory.swap_note")),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("memory.pressure_definition")),
            )
    }

    // ------------------------------------------------------------- Motherboard

    fn page_motherboard(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let dmi = &self.inventory.dmi;
        let rows = vec![
            (
                "system.manufacturer",
                dmi.system_vendor
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.model",
                dmi.system_model
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.board",
                dmi.board_name
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.board_version",
                dmi.board_version
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.bios",
                dmi.bios_vendor
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.firmware_version",
                dmi.bios_version
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "system.firmware_date",
                dmi.bios_date
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "system.boot_mode",
                dmi.boot_mode
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(theme, self.tr("nav.motherboard"), "DMI/SMBIOS fields are read from /sys/class/dmi/id. Serial numbers and machine identifiers are never read."))
            .child(self.kv_panel(theme, "system.board", rows))
            .child(self.panel_with(
                theme,
                "nav.graphics",
                None,
                {
                    let mut list = div().flex().flex_col();
                    for gpu in &self.inventory.gpus {
                        list = list.child(
                            div().flex().items_center().gap_3().py_1().border_b_1().border_color(theme.border)
                                .child(div().font_family(theme.mono_font.clone()).text_size(px(10.5)).text_color(theme.accent).child(gpu.id.clone()))
                                .child(div().text_size(px(11.0)).text_color(theme.text).child(gpu.name.clone()))
                                .child(div().text_size(px(10.0)).text_color(theme.text_faint).child(gpu.driver.clone().unwrap_or_else(|| "driver unavailable".into()))),
                        );
                    }
                    list
                },
            ))
            .child(self.device_inventory_panel(theme, cx))
    }

    fn device_inventory_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let pci_rows = flatten_pci(&self.inventory.pci_devices);
        let usb_rows = flatten_usb(&self.inventory.usb_devices);
        let mut pci = div().flex().flex_col();
        if pci_rows.is_empty() {
            pci = pci.child(empty_state(theme, self.tr("pci.none")));
        }
        for (depth, device) in pci_rows.iter().take(80) {
            pci = pci.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .pl(px(14.0 * *depth as f32))
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.accent)
                            .child(device.address.clone()),
                    )
                    .child(
                        div()
                            .w(px(190.0))
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(device.class_name.clone()),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .min_w_0()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .text_ellipsis()
                            .child(device.driver.clone().unwrap_or_else(|| "no driver".into())),
                    )
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(format!("{:04x}:{:04x}", device.vendor_id, device.device_id)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(device.current_link_speed.clone().unwrap_or_default()),
                    ),
            );
        }
        let mut usb = div().flex().flex_col();
        if usb_rows.is_empty() {
            usb = usb.child(empty_state(theme, self.tr("usb.none")));
        }
        for (depth, device) in usb_rows.iter().take(80) {
            usb = usb.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .pl(px(14.0 * *depth as f32))
                    .child(
                        div()
                            .w(px(80.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.accent)
                            .child(device.topology.clone()),
                    )
                    .child(
                        div()
                            .w(px(190.0))
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(
                                device
                                    .product
                                    .clone()
                                    .unwrap_or_else(|| device.class_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(140.0))
                            .min_w_0()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .text_ellipsis()
                            .child(device.manufacturer.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{:04x}:{:04x}",
                                device.vendor_id.unwrap_or(0),
                                device.product_id.unwrap_or(0)
                            )),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(
                                device
                                    .speed_mbps
                                    .map(|speed| format!("{speed:.0} Mb/s"))
                                    .unwrap_or_default(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(80.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(device.driver.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(
                                device
                                    .max_power_ma
                                    .map(|power| format!("{power} mA"))
                                    .unwrap_or_default(),
                            ),
                    ),
            );
        }
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(card_header(
                        theme,
                        "pci.title",
                        Some(format!(
                            "{} PCI · {} USB",
                            self.inventory.pci_devices.len(),
                            self.inventory.usb_devices.len()
                        )),
                    ))
                    .child(action_button(
                        theme,
                        self.tr("common.refresh"),
                        cx.listener(|app, _, _, cx| {
                            app.refresh_inventory();
                            cx.notify();
                        }),
                    )),
            )
            .child(pci)
            .child(
                div()
                    .mt_2()
                    .child(section_title(theme, self.tr("usb.title"))),
            )
            .child(usb)
    }

    // ----------------------------------------------------------------- Storage

    fn page_storage(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_4();
        let physical: Vec<_> = self
            .inventory
            .disks
            .iter()
            .filter(|disk| {
                matches!(
                    disk.kind,
                    DiskKind::Physical | DiskKind::DeviceMapper | DiskKind::SoftwareRaid
                )
            })
            .take(16)
            .collect();
        if physical.is_empty() {
            list = list.child(empty_state(theme, self.tr("storage.no_devices")));
        }
        for disk in physical {
            let activity = self
                .snapshot
                .disks
                .iter()
                .find(|sample| sample.name == disk.name);
            let mounts = disk
                .filesystems
                .iter()
                .map(|filesystem| {
                    format!(
                        "{} ({})",
                        filesystem.mount_point,
                        filesystem.fs_type.clone().unwrap_or_else(|| "?".into())
                    )
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let rows = vec![
                (
                    "storage.model",
                    disk.model.clone().unwrap_or_else(|| "unavailable".into()),
                    false,
                ),
                (
                    "storage.transport",
                    disk.transport
                        .clone()
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                ("storage.capacity", bytes_text(disk.size_bytes), false),
                (
                    "storage.block_size",
                    format!(
                        "logical {} · physical {}",
                        disk.logical_block_size
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into()),
                        disk.physical_block_size
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into())
                    ),
                    true,
                ),
                (
                    "storage.rotational",
                    disk.rotational
                        .map(|v| {
                            if v {
                                "storage.hard_disk"
                            } else {
                                "storage.solid_state"
                            }
                        })
                        .map(|key| self.tr(key).to_string())
                        .unwrap_or_else(|| "unavailable".into()),
                    false,
                ),
                (
                    "storage.read_only",
                    disk.read_only
                        .map(|v| {
                            if v {
                                "yes".to_string()
                            } else {
                                "no".to_string()
                            }
                        })
                        .unwrap_or_else(|| "unavailable".into()),
                    false,
                ),
                (
                    "storage.read",
                    rate_text(activity.and_then(|a| a.read_bytes_per_sec)),
                    true,
                ),
                (
                    "storage.write",
                    rate_text(activity.and_then(|a| a.write_bytes_per_sec)),
                    true,
                ),
                (
                    "storage.iops",
                    format!(
                        "{} / {}",
                        activity
                            .and_then(|a| a.read_iops)
                            .map(|v| format!("{v:.0}"))
                            .unwrap_or_else(|| "unavailable".into()),
                        activity
                            .and_then(|a| a.write_iops)
                            .map(|v| format!("{v:.0}"))
                            .unwrap_or_else(|| "unavailable".into())
                    ),
                    true,
                ),
                (
                    "storage.latency",
                    activity
                        .and_then(|a| a.average_latency_ms)
                        .map(|v| format!("{v:.2} ms"))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "storage.queue_depth",
                    activity
                        .and_then(|a| a.queue_depth)
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "storage.mounts",
                    if mounts.is_empty() {
                        "unmounted".into()
                    } else {
                        mounts
                    },
                    false,
                ),
            ];
            let utilization = activity.and_then(|a| a.utilization_percent);
            list = list.child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(disk.name.clone()),
                                    )
                                    .child(badge(theme, format!("{:?}", disk.kind), theme.accent)),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme.text_faint)
                                    .child(disk.firmware.clone().unwrap_or_default()),
                            ),
                    )
                    .child(bar(theme, utilization.map(|v| v / 100.0), theme.chart_disk))
                    .child(self.kv_panel_inner(theme, rows)),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.storage"),
                self.tr("storage.activity_note"),
            ))
            .child(self.storage_health_panel(theme, cx))
            .child(list)
    }

    // ----------------------------------------------------------------- Sensors

    fn page_sensors(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.view.visible_sensors(&self.snapshot.sensors);
        let favorites_only = self.view.favorites_only;
        let show_hidden = self.view.show_hidden;
        let sort = self.view.sensor_sort;

        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(chip(
                theme,
                self.tr("sensors.favorites_only"),
                favorites_only,
                cx.listener(|app, _, _, cx| {
                    app.view.favorites_only = !app.view.favorites_only;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("sensors.show_hidden"),
                show_hidden,
                cx.listener(|app, _, _, cx| {
                    app.view.show_hidden = !app.view.show_hidden;
                    cx.notify();
                }),
            ))
            .child(div().w(px(8.0)))
            .child(chip(
                theme,
                "CHIP",
                sort == SensorSort::Chip,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Chip;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                "LABEL",
                sort == SensorSort::Label,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Label;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                "TYPE",
                sort == SensorSort::Category,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Category;
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                "VALUE",
                sort == SensorSort::Value,
                cx.listener(|app, _, _, cx| {
                    app.view.sensor_sort = SensorSort::Value;
                    cx.notify();
                }),
            ))
            .child(div().w(px(8.0)))
            .child(tagged_chip(
                theme,
                self.tr("sensors.expand_all"),
                "sensors-expand-all",
                false,
                cx.listener(|app, _, _, cx| {
                    app.expand_all_sensor_groups();
                    cx.notify();
                }),
            ))
            .child(tagged_chip(
                theme,
                self.tr("sensors.collapse_all"),
                "sensors-collapse-all",
                false,
                cx.listener(|app, _, _, cx| {
                    app.collapse_all_sensor_groups();
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                self.tr("sensors.reset_statistics"),
                false,
                cx.listener(|app, _, _, cx| {
                    app.reset_sensor_stats();
                    cx.notify();
                }),
            ));

        let mut table = div().flex().flex_col().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border_strong)
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(div().w(px(12.0)))
                .child(div().w(px(190.0)).child(self.tr("sensors.sensor")))
                .child(div().w(px(110.0)).child(self.tr("sensors.chip")))
                .child(div().w(px(86.0)).child(self.tr("common.current")))
                .child(div().w(px(110.0)).child(self.tr("common.status")))
                .child(div().flex_1().child(format!(
                    "{} / {} / {}",
                    self.tr("common.min"),
                    self.tr("common.max"),
                    self.tr("common.avg")
                )))
                .child(div().w(px(50.0))),
        );
        if visible.is_empty() {
            table = table.child(empty_state(theme, self.tr("sensors.no_sensors")));
        }
        let mut groups: Vec<(String, Vec<&SensorReading>)> = Vec::new();
        for sensor in visible.iter().take(400) {
            match groups.iter_mut().find(|(chip, _)| chip == &sensor.chip) {
                Some((_, list)) => list.push(sensor),
                None => groups.push((sensor.chip.clone(), vec![sensor])),
            }
        }
        for (chip, list) in groups {
            let collapsed = self.settings.collapsed_sensor_groups.contains(&chip);
            let group_chip = chip.clone();
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_2()
                    .mt_2()
                    .border_b_1()
                    .border_color(theme.border_strong)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.accent)
                            .child(chip.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(format!("{} sensors", list.len())),
                    )
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        if collapsed { "EXPAND" } else { "COLLAPSE" },
                        format!("group-{chip}"),
                        collapsed,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_sensor_group(&group_chip);
                            cx.notify();
                        }),
                    )),
            );
            if !collapsed {
                for sensor in list {
                    table = table.child(self.sensor_row(theme, sensor, cx));
                }
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(page_header(theme, self.tr("nav.sensors"), "Values are normalized from hwmon/thermal interfaces. Unavailable readings are never displayed as zero."))
            .child(toolbar)
            .when_some(self.view.selected_sensor.clone(), |this, id| {
                this.child(self.sensor_inspector(&id, theme, cx))
            })
            .child(panel(theme).px_4().py_2().child(table))
    }

    fn sensor_inspector(&self, id: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(sensor) = self.snapshot.sensors.iter().find(|sensor| sensor.id == id) else {
            return panel(theme)
                .p_4()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child("The selected sensor is no longer present")
                .into_any_element();
        };
        let stats = self.sensor_stats.get(id);
        let favorite = self.view.sensor_is_favorite(sensor);
        let hidden = self.view.sensor_is_hidden(sensor);
        let mapping = hardwarescope::ui_state::alert_metric_for_sensor(sensor);
        let matching_alerts: Vec<&AlertRule> = mapping
            .map(|metric| {
                self.settings
                    .alerts
                    .iter()
                    .filter(|rule| rule.metric == metric)
                    .collect()
            })
            .unwrap_or_default();
        let age = hardwarescope::model::unix_millis().saturating_sub(sensor.timestamp_ms) / 1000;
        let sensor_favorite = sensor.clone();
        let sensor_hidden = sensor.clone();
        let reset_id = sensor.id.clone();
        let copy_id = sensor.id.clone();
        let alert_id = sensor.id.clone();

        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(sensor.label.clone()),
                            )
                            .child(badge(theme, sensor.chip.clone(), theme.accent))
                            .child(availability_badge(theme, sensor.availability)),
                    )
                    .child(tagged_chip(
                        theme,
                        "CLOSE",
                        "inspect-close",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.close_sensor_inspector();
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(tagged_chip(
                        theme,
                        "FAVORITE",
                        "inspect-fav",
                        favorite,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_favorite_sensor(&sensor_favorite);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "HIDE",
                        "inspect-hide",
                        hidden,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_hidden_sensor(&sensor_hidden);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "RESET STATS",
                        "inspect-reset",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.reset_sensor_history(&reset_id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "COPY",
                        "inspect-copy",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.copy_sensor_info(&copy_id, cx);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "CREATE ALERT",
                        "inspect-alert",
                        mapping.is_some(),
                        cx.listener(move |app, _, _, cx| {
                            app.create_alert_for_sensor(&alert_id);
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_6()
                    .child(kv(
                        theme,
                        self.tr("common.device"),
                        sensor.device.clone().unwrap_or_else(|| sensor.chip.clone()),
                        false,
                    ))
                    .child(kv(
                        theme,
                        self.tr("sensors.source"),
                        sensor.source.clone(),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.unit"),
                        sensor.unit.symbol().to_string(),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.current"),
                        sensor
                            .value
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| sensor.availability.as_str().to_string()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.min"),
                        stats
                            .and_then(|stats| stats.min)
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| "unavailable".into()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.max"),
                        stats
                            .and_then(|stats| stats.max)
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| "unavailable".into()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("common.avg"),
                        stats
                            .and_then(|stats| stats.average())
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_else(|| "unavailable".into()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        self.tr("sensors.last_update"),
                        format!("{age}s ago"),
                        true,
                    )),
            )
            .child(multi_line_chart(
                theme,
                vec![(self.series(id), theme.accent)],
                120.0,
            ))
            .when(!matching_alerts.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_title(theme, self.tr("sensors.existing_alerts")))
                        .children(matching_alerts.into_iter().map(|rule| {
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "{}: {:.1} {}",
                                    self.tr(rule.metric.label_key()),
                                    rule.threshold,
                                    rule.metric.unit().symbol()
                                ))
                                .child(availability_badge(
                                    theme,
                                    if rule.enabled {
                                        Availability::Available
                                    } else {
                                        Availability::Disabled
                                    },
                                ))
                        })),
                )
            })
            .into_any_element()
    }

    fn sensor_row(
        &self,
        theme: &Theme,
        sensor: &SensorReading,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let stats = self.sensor_stats.get(&sensor.id);
        let favorite = self.view.sensor_is_favorite(sensor);
        let hidden = self.view.sensor_is_hidden(sensor);
        let sensor_favorite = sensor.clone();
        let sensor_hidden = sensor.clone();
        let format_stat = |value: Option<f64>| {
            value
                .map(|value| sensor.unit.format(value))
                .unwrap_or_default()
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id(SharedString::from(format!("fav-{}", sensor.id)))
                    .debug_selector({
                        let id = sensor.id.clone();
                        move || format!("fav-{id}")
                    })
                    .size(px(10.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if favorite {
                        theme.accent
                    } else {
                        theme.surface_alt
                    })
                    .border_1()
                    .border_color(theme.border_strong)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.toggle_favorite_sensor(&sensor_favorite);
                        cx.notify();
                    })),
            )
            .child({
                let inspect_id = sensor.id.clone();
                div()
                    .id(SharedString::from(format!("inspect-{}", sensor.id)))
                    .debug_selector({
                        let id = sensor.id.clone();
                        move || format!("inspect-{id}")
                    })
                    .w(px(190.0))
                    .min_w_0()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(if hidden { theme.text_faint } else { theme.text })
                    .text_ellipsis()
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.inspect_sensor(inspect_id.clone());
                        cx.notify();
                    }))
                    .child(sensor.label.clone())
            })
            .child(
                div()
                    .w(px(110.0))
                    .min_w_0()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .text_ellipsis()
                    .child(sensor.chip.clone()),
            )
            .child(
                div()
                    .w(px(86.0))
                    .font_family(theme.mono_font.clone())
                    .text_size(px(11.0))
                    .text_color(theme.text)
                    .child(
                        sensor
                            .value
                            .map(|value| sensor.unit.format(value))
                            .unwrap_or_default(),
                    ),
            )
            .child(
                div()
                    .w(px(110.0))
                    .child(availability_badge(theme, sensor.availability)),
            )
            .child(
                div()
                    .flex_1()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(format!(
                        "{} / {} / {}",
                        format_stat(stats.and_then(|stats| stats.min)),
                        format_stat(stats.and_then(|stats| stats.max)),
                        format_stat(stats.and_then(|stats| stats.average()))
                    )),
            )
            .child(
                div()
                    .id(SharedString::from(format!("hide-{}", sensor.id)))
                    .debug_selector({
                        let id = sensor.id.clone();
                        move || format!("hide-{id}")
                    })
                    .w(px(50.0))
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .cursor_pointer()
                    .text_color(if hidden {
                        theme.warning
                    } else {
                        theme.text_faint
                    })
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.toggle_hidden_sensor(&sensor_hidden);
                        cx.notify();
                    }))
                    .child(if hidden { "SHOW" } else { "HIDE" }),
            )
    }

    // ------------------------------------------------------------------- Power

    fn page_power(&self, theme: &Theme) -> impl IntoElement {
        let mut batteries = div().flex().flex_col().gap_4();
        if self.snapshot.batteries.is_empty() {
            batteries = batteries.child(empty_state(theme, self.tr("power.no_battery")));
        }
        for battery in &self.snapshot.batteries {
            let rows = vec![
                ("power.status", battery.status.clone(), false),
                (
                    "power.charge",
                    battery
                        .capacity_percent
                        .map(|v| format!("{v:.1} %"))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.health_estimate",
                    battery
                        .health_percent_estimate
                        .map(|v| format!("{v:.1} %"))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.remaining_time_estimate",
                    battery
                        .time_remaining_s
                        .map(duration_text)
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.power_draw",
                    battery
                        .power_w
                        .map(|v| Unit::Watts.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.voltage",
                    battery
                        .voltage_v
                        .map(|v| Unit::Volts.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.current",
                    battery
                        .current_a
                        .map(|v| Unit::Amperes.format(v))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.cycles",
                    battery
                        .cycle_count
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "power.ac_adapter",
                    battery
                        .ac_online
                        .map(|online| {
                            if online {
                                self.tr("power.online").to_string()
                            } else {
                                self.tr("power.offline").to_string()
                            }
                        })
                        .unwrap_or_else(|| "unavailable".into()),
                    false,
                ),
                (
                    "power.energy",
                    format!(
                        "{:.2} Wh / {:.2} Wh (design {:.2} Wh)",
                        battery.energy_now_wh.unwrap_or(0.0),
                        battery.energy_full_wh.unwrap_or(0.0),
                        battery.design_wh.unwrap_or(0.0)
                    ),
                    false,
                ),
            ];
            batteries = batteries.child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(battery.name.clone()),
                            )
                            .child(availability_badge(theme, Availability::Available)),
                    )
                    .child(bar(
                        theme,
                        battery.capacity_percent.map(|v| v / 100.0),
                        theme.success,
                    ))
                    .child(self.kv_panel_inner(theme, rows)),
            );
        }

        let mut rapl = div().flex().flex_col();
        if self.snapshot.power_domains.is_empty() {
            rapl = rapl.child(empty_state(theme, self.tr("power.no_rapl")));
        }
        for domain in &self.snapshot.power_domains {
            rapl = rapl.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.5))
                            .text_color(theme.text)
                            .child(domain.name.clone()),
                    )
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(
                                domain
                                    .average_power_w
                                    .map(|v| Unit::Watts.format(v))
                                    .unwrap_or_else(|| "unavailable".into()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(140.0))
                            .child(availability_badge(theme, domain.availability)),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.power"),
                self.tr("power.estimate_note"),
            ))
            .child(batteries)
            .child(self.panel_with(theme, "power.rapl_domains", None, rapl))
    }

    // ----------------------------------------------------------------- Network

    fn page_network(&self, theme: &Theme) -> impl IntoElement {
        let (rx, tx) = self.aggregate_network();
        let mut table = div().flex().flex_col();
        if self.snapshot.networks.is_empty() {
            table = table.child(empty_state(theme, self.tr("network.no_interfaces")));
        }
        for sample in &self.snapshot.networks {
            let info = self
                .inventory
                .network
                .iter()
                .find(|info| info.name == sample.name);
            let kind_key = match info.map(|info| info.kind.as_str()) {
                Some("wifi") => "network.wifi",
                Some("ethernet") => "network.ethernet",
                Some("loopback") => "network.loopback",
                Some("vpn") => "network.vpn",
                Some("container") => "network.container",
                Some("bridge") => "network.bridge",
                _ => "network.unknown",
            };
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(11.0))
                            .text_color(theme.text)
                            .child(sample.name.clone()),
                    )
                    .child(div().w(px(90.0)).child(badge(
                        theme,
                        self.tr(kind_key),
                        if info.map(|i| i.virtual_interface).unwrap_or(false) {
                            theme.text_muted
                        } else {
                            theme.accent
                        },
                    )))
                    .child(
                        div()
                            .w(px(80.0))
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(
                                info.and_then(|i| i.operational_state.clone())
                                    .unwrap_or_else(|| "unknown".into()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(
                                info.and_then(|i| i.speed_mbps)
                                    .map(|speed| format!("{speed} Mb/s"))
                                    .unwrap_or_else(|| "unavailable".into()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(
                                info.and_then(|i| i.mtu)
                                    .map(|mtu| format!("MTU {mtu}"))
                                    .unwrap_or_default(),
                            ),
                    )
                    .child(
                        div().flex_1().child(
                            div()
                                .flex()
                                .gap_4()
                                .child(
                                    div()
                                        .font_family(theme.mono_font.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.chart_rx)
                                        .child(format!("↓ {}", rate_text(sample.rx_bytes_per_sec))),
                                )
                                .child(
                                    div()
                                        .font_family(theme.mono_font.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.chart_tx)
                                        .child(format!("↑ {}", rate_text(sample.tx_bytes_per_sec))),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .w(px(140.0))
                            .text_right()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "err {} / drop {}",
                                sample.rx_errors.unwrap_or(0) + sample.tx_errors.unwrap_or(0),
                                sample.rx_dropped.unwrap_or(0) + sample.tx_dropped.unwrap_or(0)
                            )),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(theme, self.tr("nav.network"), "Throughput uses /proc/net/dev deltas. Virtual interfaces are never summed with physical ones."))
            .child(
                panel(theme).p_4().flex().items_center().gap_6()
                    .child(section_title(theme, self.tr("network.aggregate")))
                    .child(div().flex().items_center().gap_2().child(div().size(px(5.0)).rounded_full().bg(theme.chart_rx)).child(div().font_family(theme.mono_font.clone()).text_size(px(11.0)).text_color(theme.text).child(rate_text(rx))))
                    .child(div().flex().items_center().gap_2().child(div().size(px(5.0)).rounded_full().bg(theme.chart_tx)).child(div().font_family(theme.mono_font.clone()).text_size(px(11.0)).text_color(theme.text).child(rate_text(tx))))
                    .child(div().flex_1())
                    .child(chip(theme, self.tr("network.physical"), true, |_, _, _| {})),
            )
            .child(panel(theme).px_4().py_2().child(table))
    }

    // --------------------------------------------------------------- Processes

    fn page_processes(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.view.visible_processes(&self.snapshot.processes);
        let rows: Vec<ProcessSample> = visible
            .iter()
            .take(1000)
            .map(|process| (*process).clone())
            .collect();
        let count = rows.len();
        let sort = self.view.process_sort;
        let theme_for_rows = theme.clone();
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border_strong)
            .text_size(px(9.5))
            .text_color(theme.text_faint)
            .child(div().w(px(66.0)).child(self.tr("processes.pid")))
            .child(div().w(px(230.0)).child(self.tr("processes.process")))
            .child(div().w(px(80.0)).child(self.tr("processes.cpu")))
            .child(div().w(px(110.0)).child(self.tr("processes.memory")))
            .child(div().w(px(90.0)).child(self.tr("processes.threads")))
            .child(div().flex_1().child(self.tr("processes.state")));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(page_header(
                theme,
                self.tr("nav.processes"),
                self.tr("processes.cpu_scale_note"),
            ))
            .child(div().flex().items_center().gap_2().child(badge(
                theme,
                self.freshness_text(
                    self.snapshot.process_fresh,
                    self.snapshot.process_sampled_at_ms,
                ),
                if self.snapshot.process_fresh {
                    theme.success
                } else {
                    theme.warning
                },
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(chip(
                        theme,
                        "CPU",
                        sort == ProcessSort::Cpu,
                        cx.listener(|app, _, _, cx| {
                            app.view.activate_process_sort(ProcessSort::Cpu);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        "RSS",
                        sort == ProcessSort::Memory,
                        cx.listener(|app, _, _, cx| {
                            app.view.activate_process_sort(ProcessSort::Memory);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        "NAME",
                        sort == ProcessSort::Name,
                        cx.listener(|app, _, _, cx| {
                            app.view.activate_process_sort(ProcessSort::Name);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        "PID",
                        sort == ProcessSort::Pid,
                        cx.listener(|app, _, _, cx| {
                            app.view.activate_process_sort(ProcessSort::Pid);
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(format!("{count} {}", self.tr("processes.sorted_by_cpu"))),
                    ),
            )
            .child(self.process_history_panel(theme, cx))
            .child(
                panel(theme).px_4().py_2().child(header).child(
                    uniform_list(
                        "process-rows",
                        count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                            range
                                .map(|index| {
                                    process_row(
                                        &theme_for_rows,
                                        &rows[index],
                                        index,
                                        this.process_history.is_pinned(&rows[index]),
                                        cx,
                                    )
                                })
                                .collect::<Vec<gpui::Div>>()
                        }),
                    )
                    .h(px(540.0)),
                ),
            )
    }

    fn process_history_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_2();
        if self.process_history.is_empty() {
            list = list.child(empty_state(theme, self.tr("processes.no_pinned")));
        }
        for (index, track) in self.process_history.tracks().enumerate() {
            let key = track.key;
            let cpu_points: Vec<SeriesPoint> = track.cpu.iter().copied().collect();
            let latest = track.cpu.latest().and_then(|point| point.value);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(150.0))
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(track.name.clone()),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(format!("{} · {}", track.key.pid, track.key.start_time_ms)),
                    )
                    .when(track.ended, |this| {
                        this.child(badge(theme, self.tr("processes.ended"), theme.warning))
                    })
                    .child(div().w(px(160.0)).child(multi_line_chart(
                        theme,
                        vec![(cpu_points, theme.chart_cpu)],
                        32.0,
                    )))
                    .child(
                        div()
                            .w(px(64.0))
                            .text_right()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(
                                latest
                                    .map(|value| format!("{value:.1} %"))
                                    .unwrap_or_else(|| "unavailable".into()),
                            ),
                    )
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        "UNPIN",
                        format!("unpin-{index}"),
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.process_history.unpin(&key);
                            cx.notify();
                        }),
                    )),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("processes.pinned_history")))
            .child(list)
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("processes.history_privacy")),
            )
    }

    // ------------------------------------------------------------------ System

    fn page_system(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let os = &self.inventory.os;
        let rows = vec![
            (
                "system.os",
                os.name.clone().unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.os_version",
                os.version.clone().unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            (
                "system.kernel",
                os.kernel.clone().unwrap_or_else(|| "unavailable".into()),
                true,
            ),
            ("system.architecture", os.architecture.clone(), true),
            (
                "system.desktop",
                os.desktop.clone().unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.session",
                os.session_type
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.boot_mode",
                self.inventory
                    .dmi
                    .boot_mode
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                false,
            ),
            (
                "system.virtualization",
                os.virtualization
                    .clone()
                    .unwrap_or_else(|| self.tr("system.no_virtualization").to_string()),
                false,
            ),
            (
                "system.container",
                os.container
                    .clone()
                    .unwrap_or_else(|| self.tr("system.no_virtualization").to_string()),
                false,
            ),
            ("system.uptime", duration_text(self.uptime_seconds()), true),
        ];
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(theme, self.tr("nav.system"), "Targeted read-only discovery. Hostname, username and machine identifiers are not collected."))
            .child(self.snapshot_panel(theme, cx))
            .child(self.kv_panel(theme, "nav.system", rows))
    }

    fn snapshot_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col();
        if self.saved_snapshots.is_empty() {
            list = list.child(empty_state(theme, self.tr("snapshot.none")));
        }
        for (index, saved) in self.saved_snapshots.iter().enumerate() {
            let id = saved.id;
            let selected = self.snapshot_selection.contains(&id);
            let armed = self.snapshot_delete_armed == Some(id);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.0))
                            .text_color(theme.text)
                            .child(saved.name.clone()),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "v{} · {}",
                                saved.format_version, saved.created_at_ms
                            )),
                    )
                    .child(tagged_chip(
                        theme,
                        "SELECT",
                        format!("snap-select-{index}"),
                        selected,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_snapshot_selection(id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        if armed {
                            self.tr("snapshot.confirm_delete")
                        } else {
                            self.tr("common.delete")
                        },
                        format!("snap-delete-{index}"),
                        armed,
                        cx.listener(move |app, _, _, cx| {
                            app.delete_hardware_snapshot(id);
                            cx.notify();
                        }),
                    )),
            );
        }
        let summary = self
            .snapshot_comparison
            .as_ref()
            .map(|(_, _, comparison)| {
                format!(
                    "{} added · {} removed · {} changed",
                    comparison.added.len(),
                    comparison.removed.len(),
                    comparison.changed.len()
                )
            })
            .unwrap_or_else(|| self.tr("snapshot.select_two").to_string());
        let mut changes = div().flex().flex_col();
        if let Some((_, _, comparison)) = &self.snapshot_comparison {
            for change in comparison
                .added
                .iter()
                .chain(&comparison.removed)
                .chain(&comparison.changed)
                .take(12)
            {
                changes = changes.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_0p5()
                        .text_size(px(10.0))
                        .child(
                            div()
                                .w(px(90.0))
                                .text_color(theme.accent)
                                .child(change.category.clone()),
                        )
                        .child(
                            div()
                                .w(px(150.0))
                                .min_w_0()
                                .text_color(theme.text_muted)
                                .text_ellipsis()
                                .child(change.identity.clone()),
                        )
                        .child(
                            div()
                                .w(px(130.0))
                                .text_color(theme.text)
                                .child(change.field.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .font_family(theme.mono_font.clone())
                                .text_color(theme.text_faint)
                                .child(format!(
                                    "{} → {}",
                                    change.before.clone().unwrap_or_else(|| "-".into()),
                                    change.after.clone().unwrap_or_else(|| "-".into())
                                )),
                        )
                        .child(badge(
                            theme,
                            self.tr(change.significance.label_key()),
                            theme.warning,
                        )),
                );
            }
        }
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(card_header(theme, "snapshot.title", None))
                    .child(action_button(
                        theme,
                        self.tr("snapshot.save"),
                        cx.listener(|app, _, _, cx| {
                            app.save_hardware_snapshot();
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        "TXT",
                        "snap-export-txt",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.export_snapshot_comparison(ReportFormat::Text);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "JSON",
                        "snap-export-json",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.export_snapshot_comparison(ReportFormat::Json);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "HTML",
                        "snap-export-html",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.export_snapshot_comparison(ReportFormat::Html);
                            cx.notify();
                        }),
                    )),
            )
            .child(list)
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(summary),
            )
            .child(changes)
    }

    fn page_diagnostics(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use hardwarescope::diagnostics::{
            DiagnosticAvailability, DiagnosticCategory, ObservationState, count_by_severity,
        };

        let filter = self.view.diagnostic_filter;
        let history = &self.diagnostics.history;
        let (info, warning, critical) = count_by_severity(history);

        let mut filters = div().flex().flex_wrap().gap_2().child(tagged_chip(
            theme,
            "ALL",
            "diag-filter-all",
            filter.is_none(),
            cx.listener(|app, _, _, cx| {
                app.view.diagnostic_filter = None;
                cx.notify();
            }),
        ));
        for category in DiagnosticCategory::ALL {
            filters = filters.child(tagged_chip(
                theme,
                self.tr(category.label_key()),
                format!("diag-filter-{}", category.slug()),
                filter == Some(category),
                cx.listener(move |app, _, _, cx| {
                    app.view.diagnostic_filter = Some(category);
                    cx.notify();
                }),
            ));
        }

        let mut list = div().flex().flex_col().gap_2();
        let filtered: Vec<_> = history
            .iter()
            .filter(|observation| filter.is_none_or(|value| observation.category == value))
            .rev()
            .take(80)
            .collect();
        if filtered.is_empty() {
            list = list.child(empty_state(theme, self.tr("diagnostics.none")));
        }
        for observation in filtered {
            let color = match observation.severity {
                hardwarescope::diagnostics::DiagnosticSeverity::Critical => theme.danger,
                hardwarescope::diagnostics::DiagnosticSeverity::Warning => theme.warning,
                hardwarescope::diagnostics::DiagnosticSeverity::Info => theme.accent,
            };
            let availability = match observation.availability {
                DiagnosticAvailability::Available => Availability::Available,
                DiagnosticAvailability::Stale => Availability::Stale,
                DiagnosticAvailability::Unavailable => Availability::TemporarilyUnavailable,
                DiagnosticAvailability::Unsupported => Availability::Unsupported,
            };
            let rule_id = observation.rule_id.clone();
            list = list.child(
                panel(theme)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(badge(
                                theme,
                                self.tr(observation.severity.label_key()),
                                color,
                            ))
                            .child(badge(
                                theme,
                                self.tr(observation.category.label_key()),
                                theme.text_muted,
                            ))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(self.tr(observation.title_key)),
                            )
                            .child(div().flex_1())
                            .child(availability_badge(theme, availability))
                            .when(observation.state == ObservationState::Active, |this| {
                                this.child(tagged_chip(
                                    theme,
                                    "ACK",
                                    format!("diag-ack-{}", observation.rule_id),
                                    false,
                                    cx.listener(move |app, _, _, cx| {
                                        app.acknowledge_diagnostic(&rule_id);
                                        cx.notify();
                                    }),
                                ))
                            })
                            .when(observation.state != ObservationState::Active, |this| {
                                this.child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(theme.text_faint)
                                        .child(format!("{:?}", observation.state)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .when_some(observation.device.clone(), |this, device| {
                                this.child(device)
                            })
                            .child(observation.source.clone())
                            .when_some(observation.evidence.clone(), |this, evidence| {
                                this.child(evidence)
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(self.tr(observation.explanation_key)),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(self.tr(observation.limitations_key)),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} · {} · {}",
                                observation.timestamp_ms,
                                self.tr(observation.evidence_kind.label_key()),
                                observation.rule_id
                            )),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.diagnostics"),
                self.tr("diagnostics.subtitle"),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_4()
                    .child(filters)
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(format!("INFO {info}"))
                            .child(format!("WARN {warning}"))
                            .child(format!("CRIT {critical}")),
                    ),
            )
            .child(list)
    }

    // --------------------------------------------------------------- Benchmarks

    fn page_benchmarks(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.benchmark.running;
        let workload = self.benchmark.workload;
        let progress = self
            .benchmark
            .progress
            .load(std::sync::atomic::Ordering::Relaxed);
        let mut workload_chips = div().flex().flex_wrap().gap_2();
        for item in Workload::all() {
            workload_chips = workload_chips.child(chip(
                theme,
                self.tr(item.label_key()),
                workload == item,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.workload = item;
                    app.benchmark.storage_confirmed = false;
                    cx.notify();
                }),
            ));
        }
        let mut duration_chips = div().flex().gap_2();
        for seconds in [1u64, 5, 10, 30] {
            duration_chips = duration_chips.child(chip(
                theme,
                format!("{seconds}s"),
                self.benchmark.duration_s == seconds,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.duration_s = seconds;
                    cx.notify();
                }),
            ));
        }
        let mut thread_chips = div().flex().gap_2();
        let max_threads = std::thread::available_parallelism()
            .map(|v| v.get())
            .unwrap_or(4)
            .min(8);
        for threads in [1usize, 2, 4, 8] {
            if threads > max_threads && threads != 1 {
                continue;
            }
            thread_chips = thread_chips.child(chip(
                theme,
                format!("{threads}T"),
                self.benchmark.threads == threads,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.threads = threads;
                    cx.notify();
                }),
            ));
        }
        let mut file_chips = div().flex().gap_2();
        for megabytes in [16u64, 64, 256] {
            file_chips = file_chips.child(chip(
                theme,
                format!("{megabytes} MiB"),
                self.benchmark.file_mb == megabytes,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.file_mb = megabytes;
                    cx.notify();
                }),
            ));
        }

        let storage_controls = workload.is_storage().then(|| {
            let destination = self.settings.benchmark_directory.clone();
            let info = destination
                .as_deref()
                .map(hardwarescope::destination::inspect);
            let mut container = div().flex().flex_col().gap_2().child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(section_title(
                        theme,
                        self.tr("destination.applies_benchmark"),
                    ))
                    .child(action_button(
                        theme,
                        self.tr("destination.choose"),
                        cx.listener(|app, _, _, cx| {
                            app.prompt_destination(DestinationKind::Benchmark, cx);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(
                                destination
                                    .as_ref()
                                    .map(|path| path.display().to_string())
                                    .unwrap_or_else(|| self.tr("destination.none").to_string()),
                            ),
                    ),
            );
            if let Some(info) = info {
                container = container.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .child(kv_value(
                            theme,
                            self.tr("destination.filesystem"),
                            info.filesystem
                                .clone()
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("destination.mount"),
                            info.mount_point
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("destination.device"),
                            info.device.clone().unwrap_or_else(|| "unavailable".into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("destination.available"),
                            info.available_bytes
                                .map(|value| Unit::Bytes.format(value as f64))
                                .unwrap_or_else(|| "unavailable".into()),
                        )),
                );
                if info.memory_backed {
                    container = container.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.tr("destination.warning_memory")),
                    );
                }
                if info.network_backed {
                    container = container.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.tr("destination.warning_network")),
                    );
                }
            }
            container
        });

        let mut results = div().flex().flex_col().gap_3().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.text_faint)
                        .child(format!("{} saved", self.benchmark.results.len())),
                )
                .child(div().flex_1())
                .child(chip(
                    theme,
                    "CSV",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmarks(ReportFormat::Csv);
                        cx.notify();
                    }),
                ))
                .child(chip(
                    theme,
                    "JSON",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmarks(ReportFormat::Json);
                        cx.notify();
                    }),
                ))
                .child(chip(
                    theme,
                    if app_delete_armed(self) {
                        self.tr("benchmarks.confirm_delete")
                    } else {
                        self.tr("benchmarks.delete_all")
                    },
                    app_delete_armed(self),
                    cx.listener(|app, _, _, cx| {
                        if app.view.benchmark_delete_armed {
                            app.view.benchmark_delete_armed = false;
                            app.clear_benchmark_history();
                        } else {
                            app.view.benchmark_delete_armed = true;
                        }
                        cx.notify();
                    }),
                )),
        );
        if self.benchmark.results.is_empty() {
            results = results.child(empty_state(theme, self.tr("benchmarks.no_results")));
        }
        for (index, result) in self.benchmark.results.iter().take(8).enumerate() {
            let rows = vec![
                (
                    "benchmarks.throughput",
                    result
                        .throughput_ops_per_sec
                        .map(|v| format!("{v:.0} {}/s", result.operation_unit))
                        .or_else(|| {
                            result
                                .throughput_bytes_per_sec
                                .map(|v| Unit::BytesPerSecond.format(v))
                        })
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                ("benchmarks.operations", result.operations.to_string(), true),
                (
                    "benchmarks.compression_ratio",
                    result
                        .compression_ratio
                        .map(|value| format!("{value:.3}"))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "benchmarks.decompression",
                    result
                        .decompression_bytes_per_sec
                        .map(|value| Unit::BytesPerSecond.format(value))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "benchmarks.latency",
                    result
                        .latency_ns
                        .map(|v| format!("{v:.1} ns"))
                        .unwrap_or_else(|| "unavailable".into()),
                    true,
                ),
                (
                    "benchmarks.duration",
                    format!("{} ms", result.duration_ms),
                    true,
                ),
                ("benchmarks.threads", result.threads.to_string(), true),
                (
                    "benchmarks.cpu_model",
                    result
                        .cpu_model
                        .clone()
                        .unwrap_or_else(|| "unavailable".into()),
                    false,
                ),
                ("benchmarks.app_version", result.app_version.clone(), true),
            ];
            results = results.child(
                panel(theme)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(self.tr(result.workload.label_key())),
                            )
                            .child(badge(
                                theme,
                                if result.cancelled {
                                    self.tr("benchmarks.cancelled")
                                } else if result.error.is_some() {
                                    self.tr("benchmarks.failed")
                                } else {
                                    self.tr("benchmarks.completed")
                                },
                                if result.error.is_some() {
                                    theme.danger
                                } else if result.cancelled {
                                    theme.warning
                                } else {
                                    theme.success
                                },
                            ))
                            .child(tagged_chip(
                                theme,
                                "COMPARE",
                                format!("compare-{index}"),
                                self.view.benchmark_compare.contains(&index),
                                cx.listener(move |app, _, _, cx| {
                                    app.toggle_benchmark_compare(index);
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(self.kv_panel_inner(theme, rows))
                    .when(!result.sweep.is_empty(), |this| {
                        this.child(section_title(
                            theme,
                            self.tr("benchmarks.memory_latency_sweep"),
                        ))
                        .child({
                            let mut table = div().flex().flex_col();
                            for point in &result.sweep {
                                table = table.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .py_0p5()
                                        .text_size(px(9.5))
                                        .font_family(theme.mono_font.clone())
                                        .text_color(theme.text_faint)
                                        .child(div().w(px(110.0)).child(
                                            Unit::Bytes.format(point.working_set_bytes as f64),
                                        ))
                                        .child(
                                            div()
                                                .w(px(110.0))
                                                .text_color(theme.text_muted)
                                                .child(format!("{:.1} ns", point.latency_ns)),
                                        )
                                        .child(div().child(format!(
                                            "{} accesses · {} allocated",
                                            point.accesses,
                                            Unit::Bytes.format(point.allocated_bytes as f64)
                                        ))),
                                );
                            }
                            table
                        })
                    })
                    .when_some(result.error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.danger)
                                .child(error),
                        )
                    })
                    .when(!result.notes.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_faint)
                                .child(result.notes.join(" · ")),
                        )
                    }),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.benchmarks"),
                self.tr("benchmarks.explicit_note"),
            ))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(section_title(theme, self.tr("benchmarks.workload")))
                    .child(workload_chips)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(section_title(theme, self.tr("benchmarks.duration")))
                            .child(duration_chips)
                            .child(div().w(px(10.0)))
                            .child(section_title(theme, self.tr("benchmarks.threads")))
                            .child(thread_chips),
                    )
                    .when_some(storage_controls, |this, controls| this.child(controls))
                    .child(tagged_chip(
                        theme,
                        "GPU TRANSFER",
                        "gpu-transfer",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.run_gpu_transfer();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "CORRELATE TELEMETRY",
                        "correlate-telemetry",
                        self.benchmark.correlate_telemetry,
                        cx.listener(|app, _, _, cx| {
                            app.benchmark.correlate_telemetry = !app.benchmark.correlate_telemetry;
                            cx.notify();
                        }),
                    ))
                    .when(workload.is_gpu(), |this| {
                        this.child(tagged_chip(
                            theme,
                            if self.benchmark.gpu_software {
                                "GPU SOFTWARE"
                            } else {
                                "GPU PHYSICAL"
                            },
                            "gpu-adapter",
                            self.benchmark.gpu_software,
                            cx.listener(|app, _, _, cx| {
                                app.benchmark.gpu_software = !app.benchmark.gpu_software;
                                cx.notify();
                            }),
                        ))
                    })
                    .when(workload.is_storage(), |this| {
                        this.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(chip(
                                    theme,
                                    if self.benchmark.storage_confirmed {
                                        self.tr("destination.confirmed")
                                    } else {
                                        self.tr("destination.confirm")
                                    },
                                    self.benchmark.storage_confirmed,
                                    cx.listener(|app, _, _, cx| {
                                        app.benchmark.storage_confirmed =
                                            !app.benchmark.storage_confirmed;
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_faint)
                                        .child(tagged_chip(
                                            theme,
                                            "DIRECT I/O",
                                            "bench-direct-io",
                                            self.benchmark.direct_io,
                                            cx.listener(|app, _, _, cx| {
                                                app.benchmark.direct_io = !app.benchmark.direct_io;
                                                cx.notify();
                                            }),
                                        ))
                                        .child(format!(
                                            "{}: {}",
                                            self.tr("destination.estimated_write"),
                                            Unit::Bytes.format(
                                                (self.benchmark.file_mb * 2 * 1024 * 1024) as f64
                                            )
                                        )),
                                )
                                .child(file_chips),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(if running {
                                action_button(
                                    theme,
                                    self.tr("benchmarks.cancel"),
                                    cx.listener(|app, _, _, cx| {
                                        app.cancel_benchmark();
                                        cx.notify();
                                    }),
                                )
                                .into_any_element()
                            } else {
                                primary_button(
                                    theme,
                                    self.tr("benchmarks.run"),
                                    cx.listener(|app, _, _, cx| {
                                        app.start_benchmark();
                                        cx.notify();
                                    }),
                                )
                                .into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(div().flex_1().child(bar(
                                        theme,
                                        Some(progress as f64 / 100.0),
                                        theme.accent,
                                    )))
                                    .child(
                                        div()
                                            .font_family(theme.mono_font.clone())
                                            .text_size(px(10.0))
                                            .text_color(theme.text_faint)
                                            .child(format!("{progress} %")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_faint)
                            .child(self.tr("benchmarks.safety_note")),
                    ),
            )
            .child(self.benchmark_suite_panel(theme, cx))
            .child(self.panel_with(theme, "benchmarks.results", None, results))
            .child(self.benchmark_comparison_panel(theme))
    }

    fn benchmark_suite_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.settings.selected_suite;
        let mut chips = div().flex().flex_wrap().gap_2();
        for (index, suite) in self.settings.benchmark_suites.iter().take(8).enumerate() {
            chips = chips.child(tagged_chip(
                theme,
                suite.name.clone(),
                format!("suite-{index}"),
                index == selected,
                cx.listener(move |app, _, _, cx| {
                    app.select_suite(index);
                    cx.notify();
                }),
            ));
        }
        let summary = self
            .settings
            .benchmark_suites
            .get(selected)
            .map(|suite| {
                format!(
                    "{} steps: {}",
                    suite.steps.len(),
                    suite
                        .steps
                        .iter()
                        .map(|step| format!(
                            "{} {}s/{}T",
                            step.workload.as_str(),
                            step.duration_s,
                            step.threads
                        ))
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            })
            .unwrap_or_default();
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(card_header(theme, "benchmarks.suites", None))
                    .child(action_button(
                        theme,
                        self.tr("benchmarks.save_suite"),
                        cx.listener(|app, _, _, cx| {
                            app.save_current_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "DUP",
                        "suite-dup",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.duplicate_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "DEL",
                        "suite-del",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.delete_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "SCALING 1/2/4",
                        "suite-scaling",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.create_scaling_suite();
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(if self.suite_running {
                        tagged_chip(
                            theme,
                            self.tr("benchmarks.cancel_suite"),
                            "suite-cancel",
                            true,
                            cx.listener(|app, _, _, cx| {
                                app.cancel_suite();
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    } else {
                        tagged_chip(
                            theme,
                            self.tr("benchmarks.run_suite"),
                            "suite-run",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.run_suite();
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    }),
            )
            .child(chips)
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(summary),
            )
            .when_some(self.gpu_transfer_result.clone(), |this, result| {
                this.child(
                    div()
                        .text_size(px(9.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(theme.text_muted)
                        .child(result),
                )
            })
            .child({
                let mut table = div().flex().flex_col().gap_1();
                for (workload, points) in self.scaling_summary() {
                    table = table.child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_3()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(
                                div()
                                    .w(px(110.0))
                                    .text_color(theme.text_muted)
                                    .child(workload),
                            )
                            .children(points.into_iter().map(
                                |(threads, throughput, relative, efficiency)| {
                                    div().child(format!(
                                        "{threads}T {throughput:.0}/s ×{:.2} ({:.0}%)",
                                        relative.unwrap_or(0.0),
                                        efficiency.unwrap_or(0.0) * 100.0
                                    ))
                                },
                            )),
                    );
                }
                table
            })
    }

    fn benchmark_comparison_panel(&self, theme: &Theme) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_2();
        if self.view.benchmark_compare.len() == 2 {
            let a = &self.benchmark.results[self.view.benchmark_compare[0]];
            let b = &self.benchmark.results[self.view.benchmark_compare[1]];
            let describe = |result: &BenchmarkResult| {
                format!(
                    "{} · {}T · {}",
                    result.workload.as_str(),
                    result.threads,
                    result
                        .throughput_ops_per_sec
                        .map(|value| format!("{value:.1} {}/s", result.operation_unit))
                        .or_else(|| result
                            .throughput_bytes_per_sec
                            .map(|value| Unit::BytesPerSecond.format(value)))
                        .unwrap_or_else(|| "unavailable".to_string())
                )
            };
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(kv_value(theme, "A", describe(a)))
                    .child(kv_value(theme, "B", describe(b))),
            );
            match (comparable_run(a), comparable_run(b)) {
                (Some(first), Some(second)) => match compare_runs(&first, &second) {
                    Ok(comparison) => {
                        body = body.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .child(kv_value(
                                    theme,
                                    "relative",
                                    format!("×{:.3}", comparison.relative),
                                ))
                                .child(kv_value(
                                    theme,
                                    "difference",
                                    format!("{:+.1} %", comparison.percent),
                                )),
                        );
                    }
                    Err(reason) => {
                        body = body.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.warning)
                                .child(self.tr(reason.label_key())),
                        );
                    }
                },
                _ => {
                    body = body.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.tr("benchmarks.incompatible.missing")),
                    );
                }
            }
        } else {
            body = body.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("benchmarks.select_two_results")),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("benchmarks.comparison")))
            .child(body)
    }

    // ------------------------------------------------------------------ History

    fn page_history(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = self.recording.is_some();
        let database_size = self
            .storage
            .as_ref()
            .map(|storage| storage.usage_bytes())
            .unwrap_or(0);
        let mut sessions = div().flex().flex_col();
        if self.sessions.is_empty() {
            sessions = sessions.child(empty_state(theme, self.tr("history.no_sessions")));
        }
        let page_size = 20usize;
        let pages = self.sessions.len().div_ceil(page_size).max(1);
        let page = self.view.history_page.min(pages - 1);
        for session in self.sessions.iter().skip(page * page_size).take(page_size) {
            let id = session.id;
            sessions = sessions.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(46.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(format!("#{id}")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(session.label.clone()),
                    )
                    .child(
                        div()
                            .w(px(80.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(format!("{} samples", session.sample_count)),
                    )
                    .child(div().w(px(80.0)).child(availability_badge(
                        theme,
                        match session.status {
                            hardwarescope::storage::SessionStatus::Completed => {
                                Availability::Available
                            }
                            hardwarescope::storage::SessionStatus::Interrupted => {
                                Availability::Stale
                            }
                            hardwarescope::storage::SessionStatus::Active => {
                                Availability::NotSampled
                            }
                        },
                    )))
                    .child(tagged_chip(
                        theme,
                        "OPEN",
                        format!("open-{id}"),
                        self.analysis.session_id == Some(id),
                        cx.listener(move |app, _, _, cx| {
                            app.open_recording(id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "NAME",
                        format!("name-{id}"),
                        self.view
                            .session_edit
                            .as_ref()
                            .is_some_and(|edit| edit.id == id && edit.field == SessionField::Name),
                        cx.listener(move |app, _, window, cx| {
                            app.start_session_edit(id, SessionField::Name);
                            window.focus(&app.focus_handle, cx);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "DESC",
                        format!("desc-{id}"),
                        self.view.session_edit.as_ref().is_some_and(|edit| {
                            edit.id == id && edit.field == SessionField::Description
                        }),
                        cx.listener(move |app, _, window, cx| {
                            app.start_session_edit(id, SessionField::Description);
                            window.focus(&app.focus_handle, cx);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        "CSV",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.export_session(id, ReportFormat::Csv);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        "JSON",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.export_session(id, ReportFormat::Json);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        if self.session_delete_armed == Some(id) {
                            self.tr("history.confirm_delete")
                        } else {
                            "DEL"
                        },
                        format!("del-{id}"),
                        self.session_delete_armed == Some(id),
                        cx.listener(move |app, _, _, cx| {
                            app.request_delete_session(id);
                            cx.notify();
                        }),
                    )),
            );
            if let Some(edit) = &self.view.session_edit
                && edit.id == id
            {
                sessions = sessions.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(theme.surface_alt)
                        .rounded_md()
                        .child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                            self.tr(match edit.field {
                                SessionField::Name => "history.name",
                                SessionField::Description => "history.description",
                            }),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.5))
                                .text_color(theme.text)
                                .child(format!("{}▌", edit.input.text)),
                        )
                        .child(
                            div()
                                .text_size(px(9.0))
                                .text_color(theme.text_faint)
                                .child(self.tr("history.edit_hint")),
                        ),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.history"),
                self.tr("history.recording_note"),
            ))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(section_title(theme, self.tr("history.recording")))
                                    .child(
                                        div()
                                            .font_family(theme.mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(match self.recording_status.state {
                                                RecordingState::Recording => theme.success,
                                                RecordingState::Paused => theme.warning,
                                                RecordingState::Failed => theme.danger,
                                                _ => theme.text_faint,
                                            })
                                            .child(format!(
                                                "{} · {} {} · {} {}",
                                                self.tr(self.recording_status.state.label_key()),
                                                self.recording_status.samples_written,
                                                self.tr("history.samples").to_lowercase(),
                                                self.recording_status.batches_dropped,
                                                self.tr("history.dropped").to_lowercase()
                                            )),
                                    ),
                            )
                            .child(primary_button(
                                theme,
                                if recording {
                                    self.tr("history.stop_recording")
                                } else {
                                    self.tr("history.start_recording")
                                },
                                cx.listener(|app, _, _, cx| {
                                    app.toggle_recording();
                                    cx.notify();
                                }),
                            ))
                            .when(recording, |this| {
                                this.child(action_button(
                                    theme,
                                    if self.recording_status.state == RecordingState::Paused {
                                        self.tr("history.resume_recording")
                                    } else {
                                        self.tr("history.pause_recording")
                                    },
                                    cx.listener(|app, _, _, cx| {
                                        app.toggle_recording_pause();
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(div().flex_1())
                            .child(kv_value(
                                theme,
                                self.tr("history.database_size"),
                                Unit::Bytes.format(database_size as f64),
                            ))
                            .child(kv_value(
                                theme,
                                self.tr("history.retention"),
                                format!("{} days", self.settings.recording_retention_days),
                            ))
                            .child(tagged_chip(
                                theme,
                                self.tr("history.preview_cleanup"),
                                "retention-preview".to_string(),
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.preview_retention();
                                    cx.notify();
                                }),
                            ))
                            .when_some(self.retention_preview.clone(), |this, preview| {
                                this.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_muted)
                                        .child(format!(
                                            "{}: {} sessions · {} samples",
                                            self.tr("history.eligible"),
                                            preview.sessions.len(),
                                            preview.total_samples
                                        )),
                                )
                                .child(tagged_chip(
                                    theme,
                                    if self.retention_armed {
                                        self.tr("history.confirm_cleanup")
                                    } else {
                                        self.tr("history.delete_eligible")
                                    },
                                    "retention-delete".to_string(),
                                    self.retention_armed,
                                    cx.listener(|app, _, _, cx| {
                                        app.delete_retention();
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .when_some(self.recording_status.error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.danger)
                                .child(error),
                        )
                    })
                    .when_some(
                        self.export_progress.as_ref().map(|progress| {
                            (
                                progress.load(std::sync::atomic::Ordering::Relaxed),
                                self.export_total,
                            )
                        }),
                        |this, (written, total)| {
                            this.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .font_family(theme.mono_font.clone())
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(format!(
                                                "{} {written}/{total}",
                                                self.tr("history.exporting")
                                            )),
                                    )
                                    .child(div().flex_1().child(bar(
                                        theme,
                                        (total > 0).then_some(written as f64 / total as f64),
                                        theme.accent,
                                    ))),
                            )
                        },
                    )
                    .when(!self.profile_owned, |this| {
                        this.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.warning)
                                .child(self.tr("history.profile_busy")),
                        )
                    }),
            )
            .child(
                panel(theme)
                    .px_4()
                    .py_3()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(section_title(theme, self.tr("destination.applies_export")))
                    .child(action_button(
                        theme,
                        self.tr("destination.choose"),
                        cx.listener(|app, _, _, cx| {
                            app.prompt_destination(DestinationKind::Export, cx);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(
                                self.settings
                                    .export_directory
                                    .as_ref()
                                    .map(|path| path.display().to_string())
                                    .unwrap_or_else(|| self.tr("destination.none").to_string()),
                            ),
                    ),
            )
            .when(self.analysis.session_id.is_some(), |this| {
                this.child(self.history_analysis_panel(theme, cx))
            })
            .when(!recording, |this| {
                this.child(self.recording_metric_config(theme, cx))
            })
            .child(
                self.panel_with(
                    theme,
                    "history.sessions",
                    Some(format!(
                        "{} total · page {}/{}",
                        self.sessions.len(),
                        page + 1,
                        pages
                    )),
                    div().flex().flex_col().gap_2().child(sessions).child(
                        div()
                            .flex()
                            .gap_2()
                            .child(chip(
                                theme,
                                "PREV",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.view.history_page = app.view.history_page.saturating_sub(1);
                                    cx.notify();
                                }),
                            ))
                            .child(chip(
                                theme,
                                "NEXT",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.view.history_page = app.view.history_page.saturating_add(1);
                                    cx.notify();
                                }),
                            )),
                    ),
                ),
            )
    }

    // ------------------------------------------------------------------ Reports

    fn page_reports(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut scope_row = div().flex().flex_wrap().gap_2();
        let scopes = [
            (
                "reports.hardware_inventory",
                self.report.scope.inventory,
                0u8,
            ),
            ("reports.telemetry_snapshot", self.report.scope.telemetry, 1),
            ("reports.sensors", self.report.scope.sensors, 2),
            ("reports.benchmarks", self.report.scope.benchmarks, 3),
            ("reports.history_summary", self.report.scope.history, 4),
        ];
        for (label, active, index) in scopes {
            scope_row = scope_row.child(chip(
                theme,
                self.tr(label),
                active,
                cx.listener(move |app, _, _, cx| {
                    match index {
                        0 => app.report.scope.inventory = !app.report.scope.inventory,
                        1 => app.report.scope.telemetry = !app.report.scope.telemetry,
                        2 => app.report.scope.sensors = !app.report.scope.sensors,
                        3 => app.report.scope.benchmarks = !app.report.scope.benchmarks,
                        _ => app.report.scope.history = !app.report.scope.history,
                    }
                    cx.notify();
                }),
            ));
        }
        let mut format_row = div().flex().gap_2();
        for format in ReportFormat::all() {
            format_row = format_row.child(chip(
                theme,
                match format {
                    ReportFormat::Text => self.tr("reports.text"),
                    ReportFormat::Json => self.tr("reports.json"),
                    ReportFormat::Csv => self.tr("reports.csv"),
                    ReportFormat::Html => self.tr("reports.html"),
                },
                self.report.format == format,
                cx.listener(move |app, _, _, cx| {
                    app.report.format = format;
                    cx.notify();
                }),
            ));
        }
        let preview = self
            .report
            .preview
            .clone()
            .unwrap_or_else(|| self.tr("reports.no_preview").to_string());
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.reports"),
                self.tr("reports.privacy_note"),
            ))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(section_title(theme, self.tr("reports.scope")))
                    .child(scope_row)
                    .child(section_title(theme, self.tr("reports.format")))
                    .child(format_row)
                    .child(chip(
                        theme,
                        self.tr("settings.redact"),
                        self.settings.report_redact,
                        cx.listener(|app, _, _, cx| {
                            app.settings.report_redact = !app.settings.report_redact;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(section_title(theme, self.tr("destination.applies_report")))
                            .child(action_button(
                                theme,
                                self.tr("destination.choose"),
                                cx.listener(|app, _, _, cx| {
                                    app.prompt_destination(DestinationKind::Report, cx);
                                    cx.notify();
                                }),
                            ))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(
                                        self.settings
                                            .report_directory
                                            .as_ref()
                                            .map(|path| path.display().to_string())
                                            .unwrap_or_else(|| {
                                                self.tr("destination.none").to_string()
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(primary_button(
                                theme,
                                self.tr("reports.generate"),
                                cx.listener(|app, _, _, cx| {
                                    app.generate_report();
                                    cx.notify();
                                }),
                            ))
                            .child(action_button(
                                theme,
                                self.tr("reports.save"),
                                cx.listener(|app, _, _, cx| {
                                    app.save_report();
                                    cx.notify();
                                }),
                            ))
                            .when_some(self.report.message.clone(), |this, message| {
                                this.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child(message),
                                )
                            }),
                    ),
            )
            .child(
                self.panel_with(
                    theme,
                    "reports.preview",
                    None,
                    div()
                        .id("report-preview")
                        .max_h(px(420.0))
                        .overflow_y_scroll()
                        .font_family(theme.mono_font.clone())
                        .text_size(px(9.5))
                        .text_color(theme.text_muted)
                        .child(preview),
                ),
            )
    }

    // ----------------------------------------------------------------- Settings

    fn page_settings(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = div().flex().flex_col();
        let settings_rows = [
            (
                "settings.theme",
                match self.settings.theme {
                    hardwarescope::config::ThemePreference::System => {
                        self.tr("settings.system_theme")
                    }
                    hardwarescope::config::ThemePreference::Dark => self.tr("settings.dark"),
                    hardwarescope::config::ThemePreference::Light => self.tr("settings.light"),
                },
                0u8,
            ),
            (
                "settings.language",
                match self.settings.language {
                    hardwarescope::config::Language::English => self.tr("settings.english"),
                    hardwarescope::config::Language::Romanian => self.tr("settings.romanian"),
                },
                1,
            ),
            ("settings.interval", "", 2),
            (
                "settings.gpu_policy",
                match self.settings.gpu_policy {
                    hardwarescope::platform::linux::gpu::GpuPollingPolicy::Conservative => {
                        self.tr("settings.conservative")
                    }
                    hardwarescope::platform::linux::gpu::GpuPollingPolicy::Aggressive => {
                        self.tr("settings.aggressive")
                    }
                },
                3,
            ),
            (
                "settings.temperature_unit",
                match self.settings.temperature_unit {
                    hardwarescope::config::TemperatureUnit::Celsius => self.tr("settings.celsius"),
                    hardwarescope::config::TemperatureUnit::Fahrenheit => {
                        self.tr("settings.fahrenheit")
                    }
                },
                4,
            ),
            (
                "settings.data_unit",
                match self.settings.data_unit {
                    hardwarescope::config::DataUnit::Binary => self.tr("settings.binary"),
                    hardwarescope::config::DataUnit::Decimal => self.tr("settings.decimal"),
                },
                5,
            ),
            ("settings.history_points", "", 6),
            ("settings.retention_days", "", 7),
            (
                "settings.redact",
                if self.settings.report_redact {
                    self.tr("common.enabled")
                } else {
                    self.tr("common.disabled")
                },
                8,
            ),
            (
                "settings.sidebar",
                if self.view.sidebar_collapsed {
                    self.tr("common.enabled")
                } else {
                    self.tr("common.disabled")
                },
                9,
            ),
            (
                "settings.notifications",
                if self.settings.notifications_enabled {
                    self.tr("common.enabled")
                } else {
                    self.tr("common.disabled")
                },
                10,
            ),
        ];
        for (label, value, index) in settings_rows {
            let display = match index {
                2 => format!("{} ms", self.settings.sampling_interval_ms),
                6 => self.settings.history_window_points.to_string(),
                7 => format!("{} days", self.settings.recording_retention_days),
                _ => value.to_string(),
            };
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(240.0))
                            .text_size(px(11.5))
                            .text_color(theme.text)
                            .child(self.tr(label)),
                    )
                    .child(div().flex_1())
                    .child(chip(
                        theme,
                        display,
                        true,
                        cx.listener(move |app, _, _, cx| {
                            match index {
                                0 => app.cycle_theme(),
                                1 => app.cycle_language(),
                                2 => app.cycle_interval(),
                                3 => app.cycle_gpu_policy(),
                                4 => app.cycle_temperature_unit(),
                                5 => app.cycle_data_unit(),
                                6 => {
                                    app.settings.history_window_points =
                                        if app.settings.history_window_points >= 7200 {
                                            300
                                        } else {
                                            app.settings.history_window_points * 2
                                        };
                                    app.settings.validate();
                                    app.resize_histories();
                                }
                                7 => {
                                    app.settings.recording_retention_days =
                                        if app.settings.recording_retention_days >= 30 {
                                            1
                                        } else {
                                            app.settings.recording_retention_days + 1
                                        };
                                }
                                8 => app.settings.report_redact = !app.settings.report_redact,
                                _ => app.toggle_sidebar(),
                            }
                            let _ = app
                                .settings
                                .save_to(&hardwarescope::config::settings_path());
                            cx.notify();
                        }),
                    )),
            );
        }

        let mut alerts = div().flex().flex_col();
        if self.settings.alerts.is_empty() {
            alerts = alerts.child(empty_state(theme, self.tr("alert.none")));
        }
        for (index, rule) in self.settings.alerts.iter().enumerate() {
            alerts = alerts.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(170.0))
                            .text_size(px(11.0))
                            .text_color(theme.text)
                            .child(self.tr(rule.metric.label_key())),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(format!(
                                "{:.1} {}",
                                rule.threshold,
                                rule.metric.unit().symbol()
                            )),
                    )
                    .child(chip(
                        theme,
                        "-5",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.adjust_alert(index, -5.0);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        "+5",
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.adjust_alert(index, 5.0);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        if rule.enabled {
                            self.tr("common.enabled")
                        } else {
                            self.tr("common.disabled")
                        },
                        rule.enabled,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_alert(index);
                            cx.notify();
                        }),
                    ))
                    .child(chip(
                        theme,
                        self.tr("settings.remove"),
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.remove_alert(index);
                            cx.notify();
                        }),
                    )),
            );
        }
        let mut alert_history = div().flex().flex_col();
        for event in self.alert_events.iter().rev().take(6) {
            alert_history = alert_history.child(
                div()
                    .flex()
                    .gap_3()
                    .py_1()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(10.0))
                    .text_color(theme.warning)
                    .child(self.tr(event.metric.label_key()))
                    .child(format!("{:.1} >= {:.1}", event.value, event.threshold))
                    .child(format!("@{}", event.at_ms)),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.settings"),
                self.tr("settings.threshold_note"),
            ))
            .child(self.panel_with(theme, "common.settings", None, rows))
            .child(
                self.panel_with(
                    theme,
                    "alert.title",
                    None,
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(alerts)
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(action_button(
                                    theme,
                                    self.tr("settings.add_alert"),
                                    cx.listener(|app, _, _, cx| {
                                        app.add_alert();
                                        cx.notify();
                                    }),
                                ))
                                .child(action_button(
                                    theme,
                                    self.tr("settings.reset_settings"),
                                    cx.listener(|app, _, _, cx| {
                                        app.reset_settings();
                                        cx.notify();
                                    }),
                                ))
                                .child(tagged_chip(
                                    theme,
                                    self.tr("alert.acknowledge"),
                                    "alert-ack",
                                    false,
                                    cx.listener(|app, _, _, cx| {
                                        app.acknowledge_alerts();
                                        cx.notify();
                                    }),
                                ))
                                .child(action_button(
                                    theme,
                                    self.tr("tray.enable"),
                                    cx.listener(|app, _, _, cx| {
                                        app.enable_tray();
                                        cx.notify();
                                    }),
                                ))
                                .child(action_button(
                                    theme,
                                    self.tr("backup.create"),
                                    cx.listener(|app, _, _, cx| {
                                        app.prompt_destination(DestinationKind::Backup, cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(action_button(
                                    theme,
                                    self.tr("backup.restore"),
                                    cx.listener(|app, _, _, cx| {
                                        app.prompt_destination(DestinationKind::Restore, cx);
                                        cx.notify();
                                    }),
                                )),
                        )
                        .when(!self.alert_events.is_empty(), |this| {
                            this.child(section_title(theme, self.tr("alert.history")))
                                .child(alert_history)
                        }),
                ),
            )
    }
}

fn app_delete_armed(app: &HardwareScopeApp) -> bool {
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

fn process_row(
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

fn comparable_run(result: &BenchmarkResult) -> Option<ComparableRun> {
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
