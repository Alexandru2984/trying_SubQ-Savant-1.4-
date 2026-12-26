//! Fleet workspace: read-only view of the optional collector database.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use hardwarescope::fleet::storage::AgentAvailability;
use hardwarescope::model::{Availability, format_unix_ms_utc};

use crate::app::HardwareScopeApp;
use crate::app::fleet::{
    BENCHMARK_DURATIONS_MS, BENCHMARK_THREADS, BENCHMARK_WORKLOADS, DataFreshness, RANGE_CHOICES,
    WindowStats, benchmark_progress, data_freshness, grant_display_key,
};
use crate::ui::components::*;
use crate::ui::theme::Theme;

fn availability_state(availability: AgentAvailability) -> Availability {
    match availability {
        AgentAvailability::Online => Availability::Available,
        AgentAvailability::Delayed | AgentAvailability::TemporarilyDisconnected => {
            Availability::Stale
        }
        AgentAvailability::Unreachable => Availability::TemporarilyUnavailable,
        AgentAvailability::Unknown => Availability::NotSampled,
        AgentAvailability::Disabled => Availability::Disabled,
        AgentAvailability::Revoked => Availability::Unsupported,
    }
}

impl HardwareScopeApp {
    /// Newest power reading of every source of the selected host. The values
    /// are not added up: a CPU package already contains its cores.
    pub(crate) fn fleet_power_text(&self) -> String {
        let readings: Vec<String> = self
            .fleet
            .power
            .iter()
            .map(|reading| {
                let kind = match reading.metric.as_str() {
                    "gpu.power_watts" => "GPU",
                    "battery.power_watts" => self.tr("power.battery"),
                    _ => "CPU",
                };
                let value = match reading.watts {
                    Some(watts) => hardwarescope::model::Unit::Watts.format(watts),
                    None => self.tr_dynamic(&format!("common.{}", reading.availability)),
                };
                format!(
                    "{kind} {}: {value}",
                    reading.device.as_deref().unwrap_or("-")
                )
            })
            .collect();
        if readings.is_empty() {
            self.tr("fleet.row.not_reported").to_string()
        } else {
            readings.join(" · ")
        }
    }

    pub(crate) fn page_fleet(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let totals = self.fleet.totals();
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(page_header(
                theme,
                self.tr("nav.fleet"),
                self.tr("fleet.subtitle"),
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(stat_card(
                        theme,
                        self.tr("fleet.hosts"),
                        totals.hosts.to_string(),
                        if totals.hosts > 0 {
                            Availability::Available
                        } else {
                            Availability::NotSampled
                        },
                        theme.accent,
                        true,
                    ))
                    .child(stat_card(
                        theme,
                        self.tr("fleet.online"),
                        totals.online.to_string(),
                        Availability::Available,
                        theme.success,
                        true,
                    ))
                    .child(stat_card(
                        theme,
                        self.tr("fleet.disconnected"),
                        totals.disconnected.to_string(),
                        if totals.disconnected > 0 {
                            Availability::Stale
                        } else {
                            Availability::Available
                        },
                        theme.warning,
                        true,
                    ))
                    .child(stat_card(
                        theme,
                        self.tr("fleet.open_alerts"),
                        totals.open_alerts.to_string(),
                        if totals.open_alerts > 0 {
                            Availability::Stale
                        } else {
                            Availability::Available
                        },
                        theme.danger,
                        true,
                    )),
            );

        if let Some(error) = &self.fleet.error {
            content = content.child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.warning)
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .child(SharedString::from(error.clone())),
            );
        }

        let mut host_list = div().flex().flex_col().gap_1();
        for (index, host) in self.fleet.hosts.iter().enumerate() {
            let selected = self.fleet.selected.as_deref() == Some(host.host.host_id.as_str());
            let host_id = host.host.host_id.clone();
            let host_id_for_click = host_id.clone();
            let name = host.host.display_name.clone();
            let group = if host.host.group.is_empty() {
                "-".to_string()
            } else {
                host.host.group.clone()
            };
            let availability = host.availability;
            let samples = host.samples;
            let alerts = host.open_alerts;
            let conflict = host.host.identity_conflict;
            host_list = host_list.child(
                div()
                    .id(SharedString::from(format!("fleet-host-{host_id}")))
                    .debug_selector(move || format!("fleet-host-{index}"))
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(format!(
                        "{name}, {}, {group}",
                        availability.as_str()
                    )))
                    .tab_stop(true)
                    .focusable()
                    .cursor_pointer()
                    .p_2p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected { theme.accent } else { theme.border })
                    .bg(if selected {
                        theme.surface_hover
                    } else {
                        theme.surface
                    })
                    .hover(move |this| this.bg(theme.surface_hover))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.fleet.select(&host_id_for_click);
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .text_ellipsis()
                                    .child(SharedString::from(name)),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text_faint)
                                    .child(SharedString::from(format!("{group} · {host_id}"))),
                            ),
                    )
                    .child(badge(
                        theme,
                        availability.as_str(),
                        availability_color(theme, availability_state(availability)),
                    ))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_muted)
                            .child(SharedString::from(format!(
                                "{samples} {} · {alerts} {}",
                                self.tr("word.samples"),
                                self.tr("word.alerts")
                            ))),
                    )
                    .when(conflict, |this| {
                        this.child(badge(
                            theme,
                            self.tr("fleet.identity_conflict"),
                            theme.warning,
                        ))
                    }),
            );
        }
        if self.fleet.hosts.is_empty() {
            host_list = host_list.child(empty_state(theme, self.tr("fleet.no_hosts")));
        }

        content = content.child(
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
                        .child(card_header(
                            theme,
                            self.tr("fleet.hosts"),
                            self.fleet
                                .database_path
                                .as_ref()
                                .map(|path| path.display().to_string()),
                        ))
                        .child(div().flex_1())
                        .child(tagged_chip(
                            theme,
                            self.tr("fleet.refresh"),
                            "fleet-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.fleet.reload();
                                cx.notify();
                            }),
                        )),
                )
                .child(host_list),
        );

        if let Some(host) = self.fleet.selected_summary() {
            let now_ms = if self.fleet.loaded_at_ms > 0 {
                self.fleet.loaded_at_ms
            } else {
                hardwarescope::model::unix_millis()
            };
            let (age, freshness) = data_freshness(now_ms, host.host.last_telemetry_ms, 60_000);
            let freshness = format!(
                "{age} ({})",
                match freshness {
                    DataFreshness::Never => self.tr("fleet.row.no_telemetry"),
                    DataFreshness::Fresh => self.tr("fleet.row.fresh"),
                    DataFreshness::Stale => self.tr("fleet.row.stale"),
                }
            );
            let mut rows = vec![
                (self.tr("fleet.row.host"), host.host.host_id.clone(), true),
                (
                    self.tr("fleet.row.name"),
                    host.host.display_name.clone(),
                    false,
                ),
                (
                    self.tr("fleet.row.availability"),
                    host.availability.as_str().to_string(),
                    false,
                ),
                (
                    self.tr("fleet.row.diagnostics"),
                    {
                        let summary = crate::app::fleet::host_diagnostic_summary(
                            host.availability,
                            host.host.last_telemetry_ms,
                            host.open_alerts,
                            host.failed_services,
                            now_ms,
                            60_000,
                        );
                        format!("{}: {}", summary.level.slug(), summary.reasons.join("; "))
                    },
                    false,
                ),
                (self.tr("fleet.row.power"), self.fleet_power_text(), false),
                (
                    self.tr("fleet.row.power_age"),
                    {
                        // Only readings with a value count.
                        let newest = self
                            .fleet
                            .power
                            .iter()
                            .filter(|reading| reading.watts.is_some())
                            .map(|reading| reading.timestamp_ms)
                            .max();
                        match data_freshness(now_ms, newest, 60_000) {
                            (_, DataFreshness::Never) => {
                                self.tr("fleet.row.not_reported").to_string()
                            }
                            (age, DataFreshness::Fresh) => {
                                format!("{age} ({})", self.tr("fleet.row.fresh"))
                            }
                            (age, DataFreshness::Stale) => {
                                format!("{age} ({})", self.tr("fleet.row.stale"))
                            }
                        }
                    },
                    false,
                ),
                (self.tr("fleet.row.group"), host.host.group.clone(), false),
                (
                    self.tr("fleet.row.environment"),
                    host.host.environment.clone(),
                    false,
                ),
                (self.tr("fleet.row.role"), host.host.role.clone(), false),
                (self.tr("fleet.row.os"), host.host.os.clone(), false),
                (self.tr("fleet.row.kernel"), host.host.kernel.clone(), false),
                (
                    self.tr("fleet.row.agent"),
                    host.host.agent_version.clone(),
                    true,
                ),
                (
                    self.tr("fleet.row.last_seen"),
                    host.host
                        .last_seen_ms
                        .map(format_unix_ms_utc)
                        .unwrap_or_else(|| self.tr("fleet.row.never").into()),
                    true,
                ),
                (
                    self.tr("fleet.row.last_telemetry"),
                    host.host
                        .last_telemetry_ms
                        .map(format_unix_ms_utc)
                        .unwrap_or_else(|| self.tr("fleet.row.never").into()),
                    true,
                ),
                (self.tr("fleet.row.telemetry_age"), freshness, false),
                (self.tr("fleet.row.samples"), host.samples.to_string(), true),
                (
                    self.tr("fleet.row.containers"),
                    host.containers.to_string(),
                    true,
                ),
                (
                    self.tr("fleet.row.failed_services"),
                    host.failed_services.to_string(),
                    true,
                ),
            ];
            if host.host.identity_conflict {
                rows.push((
                    self.tr("fleet.row.warning"),
                    self.tr("fleet.row.identity_conflict").to_string(),
                    false,
                ));
            }
            let mut grid = div().flex().flex_wrap().gap_x_6();
            for (key, value, mono) in rows {
                grid = grid.child(
                    div()
                        .w(px(300.0))
                        .flex_1()
                        .min_w(px(220.0))
                        .child(kv(theme, key, value, mono)),
                );
            }
            let events = self
                .fleet
                .events
                .iter()
                .take(20)
                .map(|event| {
                    div()
                        .text_size(px(10.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(theme.text_muted)
                        .child(SharedString::from(format!(
                            "{} {} {}",
                            format_unix_ms_utc(event.timestamp_ms),
                            event.severity,
                            event.kind
                        )))
                })
                .collect::<Vec<_>>();
            let services = self
                .fleet
                .services
                .iter()
                .map(|service| {
                    div()
                        .text_size(px(10.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(if service.failed {
                            theme.danger
                        } else {
                            theme.text_muted
                        })
                        .child(SharedString::from(format!(
                            "{} {}/{}",
                            service.unit, service.active_state, service.sub_state
                        )))
                })
                .collect::<Vec<_>>();
            let containers = self
                .fleet
                .containers
                .iter()
                .map(|container| {
                    div()
                        .text_size(px(10.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(theme.text_muted)
                        .child(SharedString::from(format!(
                            "{} {} {}",
                            container.name, container.image, container.state
                        )))
                })
                .collect::<Vec<_>>();
            let checks = self
                .fleet
                .checks
                .iter()
                .map(|check| {
                    div()
                        .text_size(px(10.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(if check.ok {
                            theme.success
                        } else {
                            theme.danger
                        })
                        .child(SharedString::from(format!(
                            "{} {} {}",
                            check.name,
                            if check.ok { "ok" } else { "failed" },
                            check.target
                        )))
                })
                .collect::<Vec<_>>();
            let benchmarks = self
                .fleet
                .benchmarks
                .iter()
                .take(20)
                .enumerate()
                .map(|(index, row)| {
                    let request_id = row.request_id.clone();
                    let owner_grant = self.fleet.grant_status_for(&row.request_id);
                    let (grant_key, grant_color) = match owner_grant {
                        hardwarescope::fleet::benchmark_auth::GrantStatus::Valid => {
                            ("fleet.owner_grant_valid", theme.success)
                        }
                        hardwarescope::fleet::benchmark_auth::GrantStatus::NoGrant => {
                            ("fleet.owner_grant_not_found", theme.warning)
                        }
                        hardwarescope::fleet::benchmark_auth::GrantStatus::InvalidSignature => {
                            ("fleet.owner_grant_invalid", theme.danger)
                        }
                        hardwarescope::fleet::benchmark_auth::GrantStatus::FileError => {
                            ("fleet.owner_grant_file_error", theme.danger)
                        }
                        hardwarescope::fleet::benchmark_auth::GrantStatus::NotConfigured => {
                            ("fleet.owner_grant_not_configured", theme.text_faint)
                        }
                    };
                    let status_color = match row.status.as_str() {
                        "completed" => theme.success,
                        "running" => theme.accent,
                        "interrupted" => theme.warning,
                        "rejected" | "failed" | "cancelled" => theme.danger,
                        "expired" => theme.text_faint,
                        _ => theme.warning,
                    };
                    div()
                        .id(SharedString::from(format!("fleet-benchmark-{index}")))
                        .debug_selector(move || format!("fleet-benchmark-{index}"))
                        .role(gpui::Role::Button)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .p_1p5()
                        .rounded_md()
                        .hover(move |this| this.bg(theme.surface_hover))
                        .flex()
                        .items_center()
                        .gap_2()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.fleet.select_benchmark(&request_id);
                            cx.notify();
                        }))
                        .child(badge(theme, row.status.clone(), status_color))
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_faint)
                                .child(self.tr(grant_display_key(&row.status))),
                        )
                        .child(badge(theme, self.tr(grant_key), grant_color))
                        .child(div().text_size(px(10.5)).text_color(theme.text).child(
                            SharedString::from(format!(
                                "{} · {} ms · {} {}",
                                row.workload,
                                row.duration_ms,
                                row.threads,
                                self.tr("word.thread_or_threads")
                            )),
                        ))
                        .child(
                            div()
                                .text_size(px(9.5))
                                .font_family(theme.mono_font.clone())
                                .text_color(theme.text_faint)
                                .child(SharedString::from(format!(
                                    "{} · {} {}{}",
                                    row.request_id,
                                    self.tr("word.expires"),
                                    row.expires_at_ms,
                                    row.started_at_ms
                                        .map(|started| format!(" · started {started}"))
                                        .unwrap_or_default()
                                ))),
                        )
                        .child(div().text_size(px(9.5)).text_color(theme.text_muted).child(
                            SharedString::from(benchmark_progress(row, self.fleet.loaded_at_ms)),
                        ))
                        .when_some(row.error.clone(), |this, error| {
                            this.child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.danger)
                                    .child(SharedString::from(error)),
                            )
                        })
                })
                .collect::<Vec<_>>();
            let mut benchmark_form = div().flex().items_center().gap_2().flex_wrap();
            benchmark_form = benchmark_form.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_muted)
                    .child(self.tr("fleet.benchmark_workload")),
            );
            for (index, workload) in BENCHMARK_WORKLOADS.iter().enumerate() {
                benchmark_form = benchmark_form.child(tagged_chip(
                    theme,
                    *workload,
                    workload_selector(index),
                    self.fleet.benchmark_workload == index,
                    cx.listener(move |app, _, _, cx| {
                        app.fleet.benchmark_workload = index;
                        cx.notify();
                    }),
                ));
            }
            benchmark_form = benchmark_form.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_muted)
                    .child(self.tr("fleet.benchmark_duration")),
            );
            for (index, duration) in BENCHMARK_DURATIONS_MS.iter().enumerate() {
                benchmark_form = benchmark_form.child(tagged_chip(
                    theme,
                    format!("{} ms", duration),
                    duration_selector(index),
                    self.fleet.benchmark_duration == index,
                    cx.listener(move |app, _, _, cx| {
                        app.fleet.benchmark_duration = index;
                        cx.notify();
                    }),
                ));
            }
            benchmark_form = benchmark_form.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_muted)
                    .child(self.tr("fleet.benchmark_threads")),
            );
            for (index, threads) in BENCHMARK_THREADS.iter().enumerate() {
                benchmark_form = benchmark_form.child(tagged_chip(
                    theme,
                    threads.to_string(),
                    threads_selector(index),
                    self.fleet.benchmark_threads == index,
                    cx.listener(move |app, _, _, cx| {
                        app.fleet.benchmark_threads = index;
                        cx.notify();
                    }),
                ));
            }
            benchmark_form = benchmark_form
                .child(tagged_chip(
                    theme,
                    self.tr("fleet.benchmark_submit"),
                    "fleet-benchmark-submit",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.fleet.submit_benchmark();
                        cx.notify();
                    }),
                ))
                .child(tagged_chip(
                    theme,
                    self.tr("fleet.benchmark_cancel"),
                    "fleet-benchmark-cancel",
                    self.fleet
                        .selected_benchmark_row()
                        .is_some_and(|row| row.status == "pending"),
                    cx.listener(|app, _, _, cx| {
                        app.fleet.cancel_selected_benchmark();
                        cx.notify();
                    }),
                ));
            let states = self.fleet.benchmark_state_counts();
            let grants = self.fleet.grant_summary();
            let count = |map: &std::collections::BTreeMap<String, usize>, key: &str| {
                map.get(key).copied().unwrap_or(0)
            };
            let benchmark_summary = div()
                .flex()
                .gap_3()
                .flex_wrap()
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(SharedString::from(format!(
                    "{} {} · {} {} · {} {}",
                    self.tr("fleet.count.pending"),
                    count(&states, "pending"),
                    self.tr("fleet.count.running"),
                    count(&states, "running"),
                    self.tr("fleet.count.interrupted"),
                    count(&states, "interrupted")
                )))
                .child(SharedString::from(format!(
                    "{} {} · {} {} · {} {} · {} {}",
                    self.tr("fleet.count.grants"),
                    grants.valid,
                    self.tr("fleet.count.missing"),
                    grants.no_grant,
                    self.tr("fleet.count.invalid"),
                    grants.invalid,
                    self.tr("fleet.count.unconfigured"),
                    grants.not_configured
                )));
            let alerts = self
                .fleet
                .alerts
                .iter()
                .take(20)
                .map(|alert| {
                    div()
                        .text_size(px(10.5))
                        .text_color(if alert.ended_at_ms.is_some() {
                            theme.text_muted
                        } else {
                            theme.danger
                        })
                        .child(SharedString::from(format!(
                            "{} {} {}",
                            format_unix_ms_utc(alert.started_at_ms),
                            alert.severity,
                            alert.message
                        )))
                })
                .collect::<Vec<_>>();

            content = content.child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(card_header(theme, self.tr("fleet.details"), None))
                    .when(self.fleet.investigation.is_none(), |this| {
                        this.child(tagged_chip(
                            theme,
                            self.tr("fleet.investigate"),
                            "fleet-investigate",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.fleet.open_investigation();
                                cx.notify();
                            }),
                        ))
                    })
                    .child(grid)
                    .child(section_title(theme, self.tr("fleet.benchmarks")))
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(self.tr("fleet.benchmark_hint")),
                    )
                    .child(benchmark_form)
                    .when_some(self.fleet.management_message.clone(), |this, message| {
                        this.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(message)),
                        )
                    })
                    .child(div().flex().flex_col().gap_1().children(benchmarks))
                    .child(benchmark_summary)
                    .when_some(self.fleet.benchmark_result.clone(), |this, result| {
                        this.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .text_size(px(9.5))
                                .font_family(theme.mono_font.clone())
                                .text_color(theme.text_muted)
                                .child(SharedString::from(
                                    result.chars().take(4000).collect::<String>(),
                                )),
                        )
                    })
                    .child(section_title(theme, self.tr("fleet.events")))
                    .child(div().flex().flex_col().gap_1().children(events))
                    .child(section_title(theme, self.tr("fleet.services")))
                    .child(div().flex().flex_col().gap_1().children(services))
                    .child(section_title(theme, self.tr("fleet.containers_title")))
                    .child(div().flex().flex_col().gap_1().children(containers))
                    .child(section_title(theme, self.tr("fleet.checks")))
                    .child(div().flex().flex_col().gap_1().children(checks))
                    .child(section_title(theme, self.tr("fleet.alerts")))
                    .child(div().flex().flex_col().gap_1().children(alerts)),
            );
        }

        if self.fleet.investigation.is_some() {
            content = content.child(self.fleet_investigation(theme, cx));
        }

        content
    }

    fn export_fleet_evidence(&mut self) {
        let directory = self.settings.export_directory.clone();
        match self
            .fleet
            .export_investigation_evidence(directory.as_deref())
        {
            Ok(path) => {
                self.status_message = format!("{} {}", self.tr("history.exported"), path.display())
            }
            Err(error) => self.status_message = error,
        }
    }

    /// Remote investigation for one collector host. It reuses the same
    /// chart, timeline and evidence architecture as the local Investigation
    /// workspace, with the source host id kept explicit everywhere.
    fn fleet_investigation(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use hardwarescope::ui_state::ChartViewState;

        use crate::ui::charts::{ChartEvent, ChartSeries, interactive_chart};

        let investigation = self
            .fleet
            .investigation
            .as_ref()
            .expect("checked by caller");
        let host_id = investigation.host_id.clone();
        let metric = investigation
            .metric
            .clone()
            .unwrap_or_else(|| "no metric".into());

        let mut range_row = div().flex().items_center().gap_2();
        for (range_ms, label) in RANGE_CHOICES {
            range_row = range_row.child(tagged_chip(
                theme,
                label,
                match label {
                    "15m" => "fleet-range-15m",
                    "1h" => "fleet-range-1h",
                    "6h" => "fleet-range-6h",
                    _ => "fleet-range-24h",
                },
                investigation.range_ms == range_ms,
                cx.listener(move |app, _, _, cx| {
                    app.fleet.set_investigation_range(range_ms);
                    cx.notify();
                }),
            ));
        }

        let mut metric_row = div().flex().items_center().gap_2().flex_wrap();
        for (index, name) in investigation.metrics.iter().take(16).enumerate() {
            let selected = investigation.metric.as_deref() == Some(name.as_str());
            let name = name.clone();
            metric_row = metric_row.child(tagged_chip(
                theme,
                name.clone(),
                metric_chip_selector(index),
                selected,
                cx.listener(move |app, _, _, cx| {
                    app.fleet.select_investigation_metric(&name);
                    cx.notify();
                }),
            ));
        }

        let points = investigation.chart_points();
        let chart_state = self.view.chart_state("fleet-investigation");
        let entity = cx.entity();
        let on_event = move |event: ChartEvent, _window: &mut gpui::Window, cx: &mut gpui::App| {
            entity.update(cx, |app, cx| {
                app.handle_chart_event("fleet-investigation", event);
                cx.notify();
            });
        };
        let chart = interactive_chart(
            theme,
            "fleet-investigation-chart",
            vec![ChartSeries::new(
                metric.clone(),
                points,
                theme.accent,
                fleet_unit(&metric),
            )],
            160.0,
            ChartViewState {
                hover: chart_state.hover,
                zoom: chart_state.zoom,
                frozen: chart_state.frozen,
            },
            on_event,
        );

        let replay = investigation.replay_sample().map(|point| {
            format!(
                "{} @ {} ms ({})",
                point.at_ms,
                point
                    .value
                    .map(|value| format!("{value:.3}"))
                    .unwrap_or_else(|| "no value".into()),
                metric
            )
        });

        let comparison = investigation.comparison.as_ref().map(|comparison| {
            let row = |label: &'static str, stats: &WindowStats| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text)
                            .child(format!(
                                "n={} mean={} min={} max={}",
                                stats.count,
                                stats
                                    .mean
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".into()),
                                stats
                                    .min
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".into()),
                                stats
                                    .max
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".into()),
                            )),
                    )
            };
            div()
                .flex()
                .gap_2()
                .child(row("before", &comparison.before))
                .child(row("during", &comparison.during))
                .child(row("after", &comparison.after))
        });

        let mut event_rows = div().flex().flex_col().gap_1();
        for (index, event) in investigation.events.iter().take(20).enumerate() {
            let timestamp = event.timestamp_ms;
            event_rows = event_rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(format!(
                                "{} {} {}",
                                format_unix_ms_utc(event.timestamp_ms),
                                event.severity,
                                event.kind
                            ))),
                    )
                    .child(tagged_chip(
                        theme,
                        self.tr("fleet.anchor"),
                        anchor_selector(index),
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.fleet.set_investigation_anchor(timestamp);
                            cx.notify();
                        }),
                    )),
            );
        }

        let anomalies = investigation
            .anomalies
            .iter()
            .take(20)
            .map(|anomaly| {
                div()
                    .text_size(px(10.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.warning)
                    .child(SharedString::from(format!(
                        "{} {} value={:.3} expected={:.3} deviation={:.3} {}",
                        format_unix_ms_utc(anomaly.timestamp_ms),
                        anomaly.metric,
                        anomaly.value,
                        anomaly.expected,
                        anomaly.deviation,
                        anomaly.method
                    )))
            })
            .collect::<Vec<_>>();

        let correlations = investigation
            .correlations
            .iter()
            .take(20)
            .map(|finding| {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_size(px(11.0)).text_color(theme.text).child(
                        SharedString::from(format!(
                            "{} · {}",
                            finding.relation.as_str(),
                            finding.hosts.join(", ")
                        )),
                    ))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(finding.summary.clone())),
                    )
                    .child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                        SharedString::from(format!(
                            "clock={} supporting={} contradicting={}",
                            finding.clock_quality.as_str(),
                            finding.supporting.len(),
                            finding.contradicting.len()
                        )),
                    ))
                    .when(!finding.supporting.is_empty(), |this| {
                        this.child(
                            div().text_size(px(9.5)).text_color(theme.text_faint).child(
                                SharedString::from(
                                    finding
                                        .supporting
                                        .iter()
                                        .take(3)
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                ),
                            ),
                        )
                    })
            })
            .collect::<Vec<_>>();

        let alerts = investigation
            .alerts
            .iter()
            .take(20)
            .map(|alert| {
                div()
                    .text_size(px(10.5))
                    .text_color(if alert.ended_at_ms.is_some() {
                        theme.text_muted
                    } else {
                        theme.danger
                    })
                    .child(SharedString::from(format!(
                        "{} {} {} {}",
                        format_unix_ms_utc(alert.started_at_ms),
                        alert.severity,
                        alert.rule_id,
                        alert.message
                    )))
            })
            .collect::<Vec<_>>();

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
                    .child(card_header(
                        theme,
                        self.tr("fleet.investigation"),
                        Some(host_id.clone()),
                    ))
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        self.tr("fleet.close"),
                        "fleet-close-investigation",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.fleet.close_investigation();
                            cx.notify();
                        }),
                    )),
            )
            .child(range_row)
            .child(metric_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(format!(
                                "{}: {}",
                                self.tr("fleet.clock_quality"),
                                investigation.clock_quality.as_str()
                            ))),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{} {}..{}",
                                host_id, investigation.from_ms, investigation.to_ms
                            ))),
                    ),
            )
            .child(
                panel(theme)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(chart)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(tagged_chip(
                                theme,
                                if investigation.replay_playing {
                                    self.tr("fleet.pause")
                                } else {
                                    self.tr("fleet.play")
                                },
                                "fleet-replay-play",
                                investigation.replay_playing,
                                cx.listener(|app, _, _, cx| {
                                    app.fleet.toggle_replay();
                                    cx.notify();
                                }),
                            ))
                            .child(tagged_chip(
                                theme,
                                self.tr("fleet.replay_previous"),
                                "fleet-replay-previous",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.fleet.replay_step(false);
                                    cx.notify();
                                }),
                            ))
                            .child(tagged_chip(
                                theme,
                                self.tr("fleet.replay_next"),
                                "fleet-replay-next",
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.fleet.replay_step(true);
                                    cx.notify();
                                }),
                            ))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text_muted)
                                    .child(SharedString::from(replay.unwrap_or_else(|| {
                                        self.tr("fleet.replay_idle").to_string()
                                    }))),
                            ),
                    ),
            )
            .when_some(comparison, |this, comparison| this.child(comparison))
            .child(section_title(theme, self.tr("fleet.correlations")))
            .child(div().flex().flex_col().gap_1().children(correlations))
            .child(section_title(theme, self.tr("fleet.anomalies")))
            .child(div().flex().flex_col().gap_1().children(anomalies))
            .child(section_title(theme, self.tr("fleet.alerts")))
            .child(div().flex().flex_col().gap_1().children(alerts))
            .child(section_title(theme, self.tr("fleet.timeline")))
            .child(event_rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(tagged_chip(
                        theme,
                        self.tr("fleet.export_evidence"),
                        "fleet-export-evidence",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.export_fleet_evidence();
                            cx.notify();
                        }),
                    ))
                    .when_some(investigation.message.clone(), |this, message| {
                        this.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(message)),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn workload_selector(index: usize) -> &'static str {
    match index {
        0 => "fleet-workload-0",
        1 => "fleet-workload-1",
        2 => "fleet-workload-2",
        3 => "fleet-workload-3",
        _ => "fleet-workload-4",
    }
}

fn duration_selector(index: usize) -> &'static str {
    match index {
        0 => "fleet-duration-0",
        1 => "fleet-duration-1",
        _ => "fleet-duration-2",
    }
}

fn threads_selector(index: usize) -> &'static str {
    match index {
        0 => "fleet-threads-0",
        1 => "fleet-threads-1",
        _ => "fleet-threads-2",
    }
}

fn metric_chip_selector(index: usize) -> &'static str {
    const SELECTORS: [&str; 16] = [
        "fleet-metric-0",
        "fleet-metric-1",
        "fleet-metric-2",
        "fleet-metric-3",
        "fleet-metric-4",
        "fleet-metric-5",
        "fleet-metric-6",
        "fleet-metric-7",
        "fleet-metric-8",
        "fleet-metric-9",
        "fleet-metric-10",
        "fleet-metric-11",
        "fleet-metric-12",
        "fleet-metric-13",
        "fleet-metric-14",
        "fleet-metric-15",
    ];
    SELECTORS
        .get(index)
        .copied()
        .unwrap_or("fleet-metric-other")
}

fn anchor_selector(index: usize) -> &'static str {
    const SELECTORS: [&str; 20] = [
        "fleet-anchor-0",
        "fleet-anchor-1",
        "fleet-anchor-2",
        "fleet-anchor-3",
        "fleet-anchor-4",
        "fleet-anchor-5",
        "fleet-anchor-6",
        "fleet-anchor-7",
        "fleet-anchor-8",
        "fleet-anchor-9",
        "fleet-anchor-10",
        "fleet-anchor-11",
        "fleet-anchor-12",
        "fleet-anchor-13",
        "fleet-anchor-14",
        "fleet-anchor-15",
        "fleet-anchor-16",
        "fleet-anchor-17",
        "fleet-anchor-18",
        "fleet-anchor-19",
    ];
    SELECTORS
        .get(index)
        .copied()
        .unwrap_or("fleet-anchor-other")
}

fn fleet_unit(metric: &str) -> hardwarescope::model::Unit {
    use hardwarescope::model::Unit;
    let id = metric.to_ascii_lowercase();
    if id.contains("temp") || id.contains("thermal") {
        Unit::Celsius
    } else if id.contains("freq") {
        Unit::Hertz
    } else if id.contains("power") || id.contains("watt") {
        Unit::Watts
    } else if id.contains("latency") || id.contains("await") {
        Unit::Seconds
    } else if id.contains("network") || id.contains("throughput") || id.contains("bytes_per_sec") {
        Unit::BytesPerSecond
    } else if id.contains("util")
        || id.contains("percent")
        || id.contains("pressure")
        || id.contains("used_percent")
    {
        Unit::Percent
    } else if id.contains("bytes") {
        Unit::Bytes
    } else {
        Unit::Count
    }
}
