//! Fleet workspace: read-only view of the optional collector database.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use hardwarescope::fleet::storage::AgentAvailability;
use hardwarescope::model::Availability;

use crate::app::HardwareScopeApp;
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
        for host in &self.fleet.hosts {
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
                    .debug_selector({
                        let host_id = host_id.clone();
                        move || format!("fleet-host-{host_id}")
                    })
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
                                "{samples} samples · {alerts} alerts"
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
            let mut rows = vec![
                ("Host", host.host.host_id.clone(), true),
                ("Name", host.host.display_name.clone(), false),
                (
                    "Availability",
                    host.availability.as_str().to_string(),
                    false,
                ),
                ("Group", host.host.group.clone(), false),
                ("Environment", host.host.environment.clone(), false),
                ("Role", host.host.role.clone(), false),
                ("OS", host.host.os.clone(), false),
                ("Kernel", host.host.kernel.clone(), false),
                ("Agent", host.host.agent_version.clone(), true),
                (
                    "Last seen",
                    host.host
                        .last_seen_ms
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "never".into()),
                    true,
                ),
                ("Samples", host.samples.to_string(), true),
                ("Containers", host.containers.to_string(), true),
                ("Failed services", host.failed_services.to_string(), true),
            ];
            if host.host.identity_conflict {
                rows.push((
                    "Warning",
                    "two agent instances reported the same boot".to_string(),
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
                            event.timestamp_ms, event.severity, event.kind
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
                            alert.started_at_ms, alert.severity, alert.message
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
                    .child(grid)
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

        content
    }
}
