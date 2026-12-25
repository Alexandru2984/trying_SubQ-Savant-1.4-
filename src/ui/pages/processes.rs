//! Power, network and process monitoring pages.
//!
//! Rendering only; all data comes from the collectors through the application
//! state.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn page_power(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "power.health_estimate",
                    battery
                        .health_percent_estimate
                        .map(|v| format!("{v:.1} %"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "power.remaining_time_estimate",
                    battery
                        .time_remaining_s
                        .map(duration_text)
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "power.power_draw",
                    battery
                        .power_w
                        .map(|v| Unit::Watts.format(v))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "power.voltage",
                    battery
                        .voltage_v
                        .map(|v| Unit::Volts.format(v))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "power.current",
                    battery
                        .current_a
                        .map(|v| Unit::Amperes.format(v))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "power.cycles",
                    battery
                        .cycle_count
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    false,
                ),
                (
                    "power.energy",
                    format!(
                        "{:.2} Wh / {:.2} Wh ({} {:.2} Wh)",
                        battery.energy_now_wh.unwrap_or(0.0),
                        battery.energy_full_wh.unwrap_or(0.0),
                        self.tr("word.design"),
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
                                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
            .child({
                let mut charts = div().flex().flex_wrap().gap_3();
                for battery in self.snapshot.batteries.iter().take(2) {
                    charts = charts.child(self.chart_card(
                        theme,
                        "power-battery",
                        format!("{} · {}", self.tr("power.battery"), battery.name),
                        vec![(
                            self.series(&format!("battery.{}.charge", battery.name)),
                            theme.success,
                        )],
                        vec![("charge %", theme.success)],
                        Unit::Percent,
                        cx,
                    ));
                }
                for domain in self.snapshot.power_domains.iter().take(3) {
                    charts = charts.child(self.chart_card(
                        theme,
                        "power-domain",
                        domain.name.clone(),
                        vec![(
                            self.series(&format!("powercap.{}.power", domain.id)),
                            theme.warning,
                        )],
                        vec![("W", theme.warning)],
                        Unit::Watts,
                        cx,
                    ));
                }
                charts
            })
            .child(self.energy_panel(theme, cx))
            .child(self.battery_analytics_panel(theme, cx))
            .child(self.thermal_intelligence_panel(theme, cx))
            .child(self.cpu_thermal_panel(theme))
    }

    /// Persisted power/energy observations with domain filtering and an
    /// interactive power chart. Data comes from the bounded EnergyUi query.
    fn energy_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::app::query::QueryState;
        use crate::ui::charts::{ChartSeries, interactive_chart};

        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(section_title(theme, self.tr("energy.title")));
        if self.energy.query.is_stale() {
            header = header.child(tagged_chip(
                theme,
                self.tr("energy.stale"),
                "energy-stale",
                true,
                cx.listener(|_, _, _, _| {}),
            ));
        }
        header = header.child(tagged_chip(
            theme,
            format!(
                "{}: {}",
                self.tr("energy.domain"),
                self.energy
                    .domain
                    .as_deref()
                    .unwrap_or(self.tr("value.all"))
            ),
            "energy-domain-filter",
            self.energy.domain.is_some(),
            cx.listener(|app, _, _, cx| {
                let domains = app.energy.domains();
                app.energy.domain = match &app.energy.domain {
                    None => domains.first().cloned(),
                    Some(current) => domains
                        .iter()
                        .position(|domain| domain == current)
                        .and_then(|index| domains.get(index + 1).cloned()),
                };
                cx.notify();
            }),
        ));
        match self.energy.query.state {
            QueryState::Loading => {
                header = header.child(tagged_chip(
                    theme,
                    self.tr("energy.cancel"),
                    "energy-cancel",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.energy.query.cancel();
                        cx.notify();
                    }),
                ));
            }
            _ => {
                header = header.child(tagged_chip(
                    theme,
                    self.tr("energy.refresh"),
                    "energy-refresh",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.energy.refresh();
                        cx.notify();
                    }),
                ));
            }
        }

        let visible = self.energy.visible();
        let mut body = div().flex().flex_col().gap_2();
        match &self.energy.query.state {
            QueryState::Idle => {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(self.tr("energy.idle")),
                );
            }
            QueryState::Loading => {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(self.tr("energy.loading")),
                );
            }
            QueryState::Failed(error) => {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.warning)
                        .child(SharedString::from(error.clone())),
                );
            }
            QueryState::Empty => {
                body = body.child(empty_state(theme, self.tr("energy.empty")));
            }
            QueryState::Ready => {
                let mut by_domain: std::collections::BTreeMap<
                    String,
                    Vec<hardwarescope::history::SeriesPoint>,
                > = std::collections::BTreeMap::new();
                for row in &visible {
                    if let Some(power) = row.power_watts.filter(|value| value.is_finite()) {
                        by_domain.entry(row.domain.clone()).or_default().push(
                            hardwarescope::history::SeriesPoint {
                                at_ms: row.at_ms,
                                value: Some(power),
                            },
                        );
                    }
                }
                if by_domain.is_empty() {
                    body = body.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_faint)
                            .child(self.tr("energy.no_power")),
                    );
                } else {
                    let series: Vec<ChartSeries> = by_domain
                        .into_iter()
                        .map(|(domain, points)| {
                            ChartSeries::new(domain, points, theme.accent, Unit::Watts)
                        })
                        .collect();
                    let entity = cx.entity();
                    let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
                        entity.update(cx, |app, cx| {
                            app.handle_chart_event("energy-observations", event);
                            cx.notify();
                        });
                    };
                    body = body.child(interactive_chart(
                        theme,
                        "energy-observations-chart",
                        series,
                        150.0,
                        self.view.chart_state("energy-observations"),
                        on_event,
                    ));
                }
                let qualities: std::collections::BTreeSet<&str> =
                    visible.iter().map(|row| row.quality.as_str()).collect();
                body = body.child(
                    div()
                        .text_size(px(9.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(theme.text_faint)
                        .child(SharedString::from(format!(
                            "{} {} · {} {} · {} {}",
                            visible.len(),
                            self.tr("word.rows"),
                            self.tr("word.domains"),
                            self.energy.domains().join(","),
                            self.tr("word.quality"),
                            qualities.into_iter().collect::<Vec<_>>().join(",")
                        ))),
                );
                for row in visible.iter().take(10) {
                    body = body.child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{} · {} · {} · {} · {} {} · {} {}",
                                hardwarescope::model::format_unix_ms_utc(row.at_ms),
                                row.domain,
                                row.kind,
                                row.quality,
                                self.tr("word.power"),
                                row.power_watts
                                    .map(|value| format!("{value:.3} W"))
                                    .unwrap_or_else(|| "-".to_string()),
                                self.tr("word.energy"),
                                row.energy_joules
                                    .map(|value| format!("{value:.3} J"))
                                    .unwrap_or_else(|| "-".to_string())
                            ))),
                    );
                }
            }
        }

        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(header)
            .child(body)
    }

    /// Thermal intelligence summary and interactive temperature chart over
    /// the bounded in-memory histories. No database work happens here.
    fn thermal_intelligence_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::ui::charts::{ChartSeries, interactive_chart};
        use hardwarescope::thermal::{
            ThermalSample, recovery_windows, thermal_trend, throttling_indicators,
        };

        let workload = hardwarescope::profile::classify_workload(&self.snapshot);
        let mut series: Vec<(String, Vec<hardwarescope::history::SeriesPoint>)> = Vec::new();
        for (id, history) in &self.histories {
            let lower = id.to_ascii_lowercase();
            if !(lower.contains("temperature") || lower.contains("temp")) {
                continue;
            }
            let points: Vec<_> = history.points().copied().collect();
            if !points.is_empty() {
                series.push((id.clone(), points));
            }
        }
        series.sort_by(|left, right| left.0.cmp(&right.0));
        let Some((id, points)) = series.first() else {
            return panel(theme).p_3().child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("thermal.unavailable")),
            );
        };
        let samples: Vec<ThermalSample> = points
            .iter()
            .map(|point| ThermalSample {
                at_ms: point.at_ms,
                celsius: point.value,
                workload,
            })
            .collect();
        let trend = thermal_trend(&samples, 60_000);
        let recoveries = recovery_windows(&samples, 60_000);
        let latest_recovery = recoveries.last();
        let max_temperature = samples
            .iter()
            .filter_map(|sample| sample.celsius)
            .fold(None, |max: Option<f64>, value| {
                Some(max.map_or(value, |max| max.max(value)))
            });
        let limit = self
            .inventory
            .thermal_limits
            .iter()
            .filter_map(|limit| limit.celsius)
            .fold(None, |min: Option<f64>, value| {
                Some(min.map_or(value, |min| min.min(value)))
            });
        let throttle = throttling_indicators(
            self.snapshot.throttling.package_delta,
            None,
            max_temperature,
            limit,
            self.snapshot.cpu.total_usage_percent,
        );
        let chart_points: Vec<_> = points
            .iter()
            .filter(|point| point.value.is_some())
            .copied()
            .collect();
        let entity = cx.entity();
        let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
            entity.update(cx, |app, cx| {
                app.handle_chart_event("thermal-intelligence", event);
                cx.notify();
            });
        };
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("thermal.title")))
            .child(
                div()
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_faint)
                    .child(SharedString::from(format!(
                        "{id} · {} {} · {} {} °C/min · {} {} · {} {} · {} {} ({})",
                        self.tr("word.trend"),
                        trend.phase.slug(),
                        self.tr("word.slope"),
                        trend
                            .slope_c_per_min
                            .map(|value| format!("{value:+.2}"))
                            .unwrap_or_else(|| "-".to_string()),
                        self.tr("word.sustained"),
                        trend.sustained,
                        self.tr("word.recoveries"),
                        recoveries.len(),
                        self.tr("word.throttle"),
                        throttle.confidence.slug(),
                        throttle.explanation
                    ))),
            )
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(SharedString::from(match latest_recovery {
                        Some(window) => format!(
                            "{} {} ms · {} {:.1} °C · {} {}",
                            self.tr("thermal.recovery.last"),
                            window.duration_ms,
                            self.tr("thermal.recovery.drop"),
                            window.drop_c,
                            self.tr("thermal.recovery.settled"),
                            self.tr(if window.settled {
                                "common.yes"
                            } else {
                                "common.no"
                            })
                        ),
                        None => self.tr("thermal.no_recovery").to_string(),
                    })),
            )
            .child(interactive_chart(
                theme,
                "thermal-intelligence-chart",
                vec![ChartSeries::new(
                    id.clone(),
                    chart_points,
                    theme.warning,
                    Unit::Celsius,
                )],
                140.0,
                self.view.chart_state("thermal-intelligence"),
                on_event,
            ))
    }

    /// Battery Analytics panel over the bounded BatteryUi report.
    fn battery_analytics_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::app::query::QueryState;
        use crate::ui::charts::{ChartSeries, interactive_chart};

        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(section_title(theme, self.tr("battery.title")));
        if self.battery.query.is_stale() {
            header = header.child(tagged_chip(
                theme,
                self.tr("battery.stale"),
                "battery-stale",
                true,
                cx.listener(|_, _, _, _| {}),
            ));
        }
        if self.battery.query.state == QueryState::Loading {
            header = header.child(tagged_chip(
                theme,
                self.tr("battery.cancel"),
                "battery-cancel",
                false,
                cx.listener(|app, _, _, cx| {
                    app.battery.query.cancel();
                    cx.notify();
                }),
            ));
        } else {
            header = header.child(tagged_chip(
                theme,
                self.tr("battery.refresh"),
                "battery-refresh",
                false,
                cx.listener(|app, _, _, cx| {
                    app.battery.refresh();
                    cx.notify();
                }),
            ));
        }

        let mut body = div().flex().flex_col().gap_2();
        match &self.battery.query.state {
            QueryState::Idle => {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(self.tr("battery.not_loaded")),
                )
            }
            QueryState::Loading => {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(self.tr("battery.loading")),
                )
            }
            QueryState::Failed(error) => {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.warning)
                        .child(SharedString::from(error.clone())),
                )
            }
            QueryState::Empty => body = body.child(empty_state(theme, self.tr("battery.empty"))),
            QueryState::Ready => {
                if let Some(report) = &self.battery.report {
                    let capacity = &report.capacity;
                    body = body.child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{} {} Wh -> {} Wh · {} {} Wh · {} {} · {} {}",
                                self.tr("battery.capacity.full"),
                                capacity
                                    .earliest_full_wh
                                    .map(|v| format!("{v:.2}"))
                                    .unwrap_or_else(|| "-".into()),
                                capacity
                                    .latest_full_wh
                                    .map(|v| format!("{v:.2}"))
                                    .unwrap_or_else(|| "-".into()),
                                self.tr("battery.capacity.design"),
                                capacity
                                    .design_wh
                                    .map(|v| format!("{v:.2}"))
                                    .unwrap_or_else(|| "-".into()),
                                self.tr("battery.capacity.change"),
                                capacity
                                    .observed_change_percent
                                    .map(|v| format!("{v:+.2}%"))
                                    .unwrap_or_else(|| "-".into()),
                                self.tr("battery.capacity.ratio"),
                                capacity
                                    .design_ratio_percent
                                    .map(|v| format!("{v:.2}%"))
                                    .unwrap_or_else(|| "-".into())
                            ))),
                    );
                    body = body.child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                        SharedString::from(match &report.runtime {
                            Ok(estimate) => format!(
                                "{} {:.0} min {} {:.2} W ({} {}, {} {:.1}%)",
                                self.tr("battery.runtime.estimate"),
                                estimate.minutes,
                                self.tr("battery.runtime.at"),
                                estimate.discharge_watts,
                                estimate.observations,
                                self.tr("battery.runtime.samples"),
                                self.tr("battery.runtime.variability"),
                                estimate.variability_percent
                            ),
                            Err(refusal) => format!(
                                "{}: {}",
                                self.tr("battery.runtime.refused"),
                                refusal.slug()
                            ),
                        }),
                    ));
                    let points: Vec<hardwarescope::history::SeriesPoint> = capacity
                        .points
                        .iter()
                        .filter_map(|point| {
                            point
                                .full_wh
                                .map(|value| hardwarescope::history::SeriesPoint {
                                    at_ms: point.at_ms,
                                    value: Some(value),
                                })
                        })
                        .collect();
                    if !points.is_empty() {
                        let entity = cx.entity();
                        let on_event =
                            move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
                                entity.update(cx, |app, cx| {
                                    app.handle_chart_event("battery-analytics", event);
                                    cx.notify();
                                });
                            };
                        body = body.child(interactive_chart(
                            theme,
                            "battery-analytics-chart",
                            vec![ChartSeries::new(
                                self.tr("battery.full_charge_wh").to_string(),
                                points,
                                theme.accent,
                                Unit::Text,
                            )],
                            130.0,
                            self.view.chart_state("battery-analytics"),
                            on_event,
                        ));
                    }
                }
            }
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(header)
            .child(body)
    }

    // ----------------------------------------------------------------- Network

    pub(crate) fn page_network(&self, theme: &Theme) -> impl IntoElement {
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
                                    .unwrap_or_else(|| self.tr("network.state_unknown").into()),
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
                                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                                        .child(format!(
                                            "↓ {}",
                                            rate_text(theme, sample.rx_bytes_per_sec)
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family(theme.mono_font.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.chart_tx)
                                        .child(format!(
                                            "↑ {}",
                                            rate_text(theme, sample.tx_bytes_per_sec)
                                        )),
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
                                "{} {} / {} {}",
                                self.tr("word.err"),
                                sample.rx_errors.unwrap_or(0) + sample.tx_errors.unwrap_or(0),
                                self.tr("word.drop"),
                                sample.rx_dropped.unwrap_or(0) + sample.tx_dropped.unwrap_or(0)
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
                self.tr("nav.network"),
                self.tr("network.subtitle"),
            ))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .items_center()
                    .gap_6()
                    .child(section_title(theme, self.tr("network.aggregate")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(5.0)).rounded_full().bg(theme.chart_rx))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(rate_text(theme, rx)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(5.0)).rounded_full().bg(theme.chart_tx))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(rate_text(theme, tx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(chip(theme, self.tr("network.physical"), true, |_, _, _| {})),
            )
            .child(panel(theme).px_4().py_2().child(table))
    }

    // --------------------------------------------------------------- Processes

    pub(crate) fn page_processes(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.view.visible_processes(&self.snapshot.processes);
        let rows: Vec<(usize, ProcessSample)> = if self.view.process_tree {
            let owned: Vec<ProcessSample> = visible
                .iter()
                .take(1000)
                .map(|process| (*process).clone())
                .collect();
            hardwarescope::ui_state::process_tree_order(&owned)
                .into_iter()
                .map(|node| (node.depth, node.process.clone()))
                .collect()
        } else {
            visible
                .iter()
                .take(1000)
                .map(|process| (0, (*process).clone()))
                .collect()
        };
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
            .child(div().w(px(84.0)).child(self.tr("processes.read_rate")))
            .child(div().w(px(84.0)).child(self.tr("processes.write_rate")))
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
                        self.tr("chip.name"),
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
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.tree"),
                        "process-tree",
                        self.view.process_tree,
                        cx.listener(|app, _, _, cx| {
                            app.view.process_tree = !app.view.process_tree;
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
            .child(self.process_details_panel(theme))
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
                                        &rows[index].1,
                                        index,
                                        rows[index].0,
                                        this.process_history.is_pinned(&rows[index].1),
                                        cx,
                                    )
                                })
                                .collect::<Vec<gpui::Div>>()
                        }),
                    )
                    .h(px(540.0)),
                ),
            )
            .when(count == 0, |this| {
                this.child(empty_state(
                    theme,
                    self.tr(
                        match self.view.process_empty_kind(&self.snapshot.processes) {
                            hardwarescope::ui_state::EmptyKind::NoMatches => "processes.no_matches",
                            _ => "processes.no_processes",
                        },
                    ),
                ))
            })
    }

    fn process_details_panel(&self, theme: &Theme) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_1();
        match &self.selected_process {
            Some(process) => {
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .child(kv_value(theme, "PID", process.pid.to_string()))
                        .child(kv_value(
                            theme,
                            self.tr("processes.process"),
                            process.name.clone(),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("processes.threads"),
                            process
                                .threads
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            "PPID",
                            process
                                .ppid
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        )),
                );
                if let Some(info) = &self.cgroup_info {
                    let memory = |value: Option<u64>| {
                        value
                            .map(|v| Unit::Bytes.format(v as f64))
                            .unwrap_or_else(|| self.tr("value.unavailable").into())
                    };
                    body = body
                        .child(kv_value(
                            theme,
                            "cgroup v2",
                            info.path
                                .clone()
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            "memory.current",
                            memory(info.memory_current_bytes),
                        ))
                        .child(kv_value(
                            theme,
                            "memory.max",
                            info.memory_max_bytes
                                .map(|v| Unit::Bytes.format(v as f64))
                                .unwrap_or_else(|| self.tr("processes.cgroup.unlimited").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("processes.cgroup.memory_usage"),
                            hardwarescope::platform::linux::cgroup::memory_usage_percent(info)
                                .map(|v| format!("{v:.1} %"))
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("processes.cgroup.throttled"),
                            hardwarescope::platform::linux::cgroup::cpu_throttle_percent(&info.cpu)
                                .map(|v| format!("{v:.1} %"))
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("processes.cgroup.io"),
                            format!(
                                "{} / {}",
                                memory(info.io_read_bytes),
                                memory(info.io_write_bytes)
                            ),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("processes.cgroup.pressure"),
                            format!(
                                "{} / {} / {}",
                                info.memory_pressure_some_avg10
                                    .map(|v| format!("{v:.2} %"))
                                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                                info.cpu_pressure_some_avg10
                                    .map(|v| format!("{v:.2} %"))
                                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                                info.io_pressure_some_avg10
                                    .map(|v| format!("{v:.2} %"))
                                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                            ),
                        ))
                        .child(availability_badge(theme, info.availability));
                }
            }
            None => body = body.child(empty_state(theme, self.tr("processes.select_details"))),
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("processes.details")))
            .child(body)
    }

    pub(crate) fn process_history_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                            ),
                    )
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.unpin"),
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
}
