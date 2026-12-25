//! Hardware topology, capability matrix and longitudinal health workspace.

use std::collections::HashSet;

use hardwarescope::evidence::CapabilityState;
use hardwarescope::health::{ComponentHealth, HealthChange, HealthState};
use hardwarescope::model::Unit;
use hardwarescope::topology::TopologyKind;

use super::*;
use crate::ui::charts::{ChartSeries, interactive_chart};

impl HardwareScopeApp {
    fn topology_filter_chips(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let filters = [
            (None, "ALL", "all"),
            (Some(TopologyKind::Cpu), "CPU", "cpu"),
            (Some(TopologyKind::Memory), "MEM", "memory"),
            (Some(TopologyKind::PciDevice), "PCI", "pci"),
            (Some(TopologyKind::UsbDevice), "USB", "usb"),
            (Some(TopologyKind::Gpu), "GPU", "gpu"),
            (Some(TopologyKind::StorageDevice), "SSD", "storage"),
            (Some(TopologyKind::NetworkAdapter), "NET", "network"),
            (Some(TopologyKind::Battery), "BAT", "battery"),
            (Some(TopologyKind::SensorChip), "SNS", "sensor"),
        ];
        let mut row = div().flex().flex_wrap().gap_2();
        for (kind, label, slug) in filters {
            row = row.child(tagged_chip(
                theme,
                label,
                format!("topology-filter-{slug}"),
                self.view.topology_filter == kind,
                cx.listener(move |app, _, _, cx| {
                    app.view.topology_filter = kind;
                    cx.notify();
                }),
            ));
        }
        row
    }

    fn topology_visible_ids(&self) -> HashSet<String> {
        let query = self.view.search.text.trim().to_ascii_lowercase();
        let filter = self.view.topology_filter;
        let mut visible = HashSet::new();
        for node in &self.topology.nodes {
            let matches_kind = filter.is_none_or(|kind| node.kind == kind);
            let matches_query = query.is_empty()
                || node.label.to_ascii_lowercase().contains(&query)
                || node.kind.slug().contains(&query)
                || node.details.iter().any(|(key, value)| {
                    key.to_ascii_lowercase().contains(&query)
                        || value.to_ascii_lowercase().contains(&query)
                });
            if matches_kind && matches_query {
                visible.insert(node.id.clone());
                let mut parent = node.parent.clone();
                while let Some(id) = parent {
                    if !visible.insert(id.clone()) {
                        break;
                    }
                    parent = self.topology.node(&id).and_then(|node| node.parent.clone());
                }
            }
        }
        visible
    }

    fn topology_rows(
        &self,
        parent: &str,
        depth: usize,
        visible: &HashSet<String>,
        theme: &Theme,
        cx: &mut Context<Self>,
        rows: &mut Vec<AnyElement>,
    ) {
        for node in self.topology.children(parent) {
            if !visible.contains(&node.id) {
                continue;
            }
            let has_children = self.topology.children(&node.id).next().is_some();
            let collapsed = self.view.topology_is_collapsed(&node.id);
            let selected = self.view.topology_selected.as_deref() == Some(node.id.as_str());
            let toggle_id = node.id.clone();
            let select_id = node.id.clone();
            let key_id = node.id.clone();
            let accessible_label = node.label.clone();
            let marker = if has_children {
                if collapsed { "▸" } else { "▾" }
            } else {
                "·"
            };
            let toggle: AnyElement = if has_children {
                tagged_chip(
                    theme,
                    marker,
                    format!("topo-toggle-{toggle_id}"),
                    false,
                    cx.listener(move |app, _, _, cx| {
                        app.view.toggle_topology_node(&toggle_id);
                        cx.notify();
                    }),
                )
                .into_any_element()
            } else {
                div()
                    .w(px(18.0))
                    .flex()
                    .justify_center()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(marker)
                    .into_any_element()
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("topo-row-{}", node.id)))
                    .debug_selector({
                        let id = node.id.clone();
                        move || format!("topo-{}", id)
                    })
                    .ml(px(depth as f32 * 14.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .role(gpui::Role::Button)
                    .aria_label(accessible_label)
                    .when(selected, |this| this.bg(theme.accent_soft))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.view.select_topology_node(&select_id);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |app, event: &gpui::KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            app.view.select_topology_node(&key_id);
                            cx.notify();
                        }
                    }))
                    .child(toggle)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(node.label.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(8.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(node.kind.slug().replace('_', " ")),
                    )
                    .child(availability_badge(theme, node.availability))
                    .into_any_element(),
            );
            if has_children && !collapsed {
                self.topology_rows(&node.id, depth + 1, visible, theme, cx, rows);
            }
        }
    }

    fn topology_tree(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.topology_visible_ids();
        let mut rows = Vec::new();
        self.topology_rows("system", 0, &visible, theme, cx, &mut rows);
        const MAX_RENDERED_ROWS: usize = 400;
        let truncated = rows.len() > MAX_RENDERED_ROWS;
        rows.truncate(MAX_RENDERED_ROWS);
        let body = if rows.is_empty() {
            div()
                .child(empty_state(theme, self.tr("topology.empty")))
                .into_any_element()
        } else {
            let mut body = div().flex().flex_col().children(rows);
            if truncated {
                body = body.child(
                    div()
                        .py_2()
                        .text_size(px(9.5))
                        .text_color(theme.text_faint)
                        .child(self.tr("topology.truncated")),
                );
            }
            body.into_any_element()
        };
        panel(theme)
            .p_3()
            .flex_1()
            .min_w(px(420.0))
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("topology.tree")))
            .child(body)
    }

    fn topology_detail(&self, theme: &Theme) -> impl IntoElement {
        let selected = self
            .view
            .topology_selected
            .as_deref()
            .and_then(|id| self.topology.node(id))
            .or_else(|| self.topology.node("system"));
        let mut details = div().flex().flex_col();
        if let Some(node) = selected {
            for (key, value) in &node.details {
                details = details.child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_muted)
                                .child(key.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_right()
                                .font_family(theme.mono_font.clone())
                                .text_size(px(9.5))
                                .text_color(theme.text)
                                .child(value.clone()),
                        ),
                );
            }
            if !node.sensor_ids.is_empty() {
                details = details.child(
                    div()
                        .mt_2()
                        .text_size(px(9.5))
                        .text_color(theme.text_muted)
                        .child(format!(
                            "{}: {}",
                            self.tr("topology.sensors"),
                            node.sensor_ids.join(", ")
                        )),
                );
            }
            let related: Vec<String> = self
                .topology
                .edges
                .iter()
                .filter(|edge| edge.from == node.id || edge.to == node.id)
                .take(20)
                .map(|edge| {
                    format!(
                        "{} {} {}",
                        edge.from,
                        format!("{:?}", edge.relation).to_ascii_lowercase(),
                        edge.to
                    )
                })
                .collect();
            if !related.is_empty() {
                details = details.child(
                    div()
                        .mt_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_title(theme, self.tr("topology.relationships")))
                        .children(related.into_iter().map(|line| {
                            div()
                                .font_family(theme.mono_font.clone())
                                .text_size(px(8.5))
                                .text_color(theme.text_faint)
                                .child(line)
                        })),
                );
            }
        } else {
            details = details.child(empty_state(theme, self.tr("topology.no_selection")));
        }
        panel(theme)
            .p_3()
            .w(px(380.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("topology.details")))
            .child(details)
    }

    fn capability_color(theme: &Theme, state: CapabilityState) -> Rgba {
        match state {
            CapabilityState::Supported => theme.success,
            CapabilityState::PermissionRestricted | CapabilityState::TemporarilyUnavailable => {
                theme.warning
            }
            CapabilityState::Unsupported
            | CapabilityState::NotDetected
            | CapabilityState::Stale => theme.text_muted,
            CapabilityState::Estimated => theme.accent,
        }
    }

    fn capability_panel(&self, theme: &Theme) -> impl IntoElement {
        let mut list = div().flex().flex_col();
        if self.topology.capabilities.is_empty() {
            list = list.child(empty_state(theme, self.tr("common.unavailable")));
        }
        for capability in &self.topology.capabilities {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(170.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text)
                            .child(capability.id.clone()),
                    )
                    .child(badge(
                        theme,
                        format!("{:?}", capability.state),
                        Self::capability_color(theme, capability.state),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .text_ellipsis()
                            .child(capability.detail.clone()),
                    ),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("topology.capabilities")))
            .child(list)
    }

    fn health_color(theme: &Theme, state: HealthState) -> Rgba {
        match state {
            HealthState::Healthy => theme.success,
            HealthState::Attention => theme.warning,
            HealthState::Degraded | HealthState::Critical => theme.danger,
            HealthState::Unknown | HealthState::Unsupported => theme.text_muted,
        }
    }

    fn health_component(&self, theme: &Theme, component: &ComponentHealth) -> impl IntoElement {
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(badge(
                        theme,
                        self.tr(component.state.label_key()),
                        Self::health_color(theme, component.state),
                    ))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(component.label.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(8.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(self.tr_dynamic(component.kind.label_key())),
                    ),
            )
            .child(
                div()
                    .text_size(px(9.0))
                    .text_color(theme.text_muted)
                    .child(format!(
                        "{} {}",
                        component.evidence.len(),
                        self.tr("word.evidence")
                    )),
            )
            .when(!component.missing.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(9.0))
                        .text_color(theme.text_faint)
                        .child(component.missing.join("; ")),
                )
            })
    }

    fn health_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_wrap().gap_2();
        if let Some(profile) = &self.health_profile {
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(badge(
                        theme,
                        self.tr(profile.overall_state().label_key()),
                        Self::health_color(theme, profile.overall_state()),
                    ))
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} · {} {}",
                                hardwarescope::model::format_unix_ms_utc(profile.created_at_ms),
                                profile.components.len(),
                                self.tr("word.components")
                            )),
                    ),
            );
            for component in profile.components.iter().take(12) {
                body = body.child(
                    div()
                        .w(px(300.0))
                        .child(self.health_component(theme, component)),
                );
            }
        } else {
            body = body.child(empty_state(theme, self.tr("topology.health.empty")));
        }

        let mut history = div().flex().flex_col().gap_1();
        if self.health_ui.profiles.is_empty() {
            history = history.child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("topology.health.no_history")),
            );
        }
        for (index, saved) in self.health_ui.profiles.iter().take(20).enumerate() {
            let id = saved.id;
            history = history.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(60.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text)
                            .child(format!("#{id}")),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(8.5))
                            .text_color(theme.text_muted)
                            .child(hardwarescope::model::format_unix_ms_utc(
                                saved.created_at_ms,
                            )),
                    )
                    .child(badge(
                        theme,
                        self.tr(saved.overall_state.label_key()),
                        Self::health_color(theme, saved.overall_state),
                    ))
                    .child(
                        div()
                            .w(px(90.0))
                            .text_size(px(8.5))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} {}",
                                saved.component_count,
                                self.tr("word.components")
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(8.5))
                            .text_color(theme.text_faint)
                            .text_ellipsis()
                            .child(saved.app_version.clone()),
                    )
                    .child(tagged_chip(
                        theme,
                        "A",
                        format!("health-a-{index}"),
                        self.health_ui.before == Some(id),
                        cx.listener(move |app, _, _, cx| {
                            app.select_health_before(id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "B",
                        format!("health-b-{index}"),
                        self.health_ui.after == Some(id),
                        cx.listener(move |app, _, _, cx| {
                            app.select_health_after(id);
                            cx.notify();
                        }),
                    )),
            );
        }
        history = history.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .mt_2()
                .child(tagged_chip(
                    theme,
                    self.tr("topology.health.reload"),
                    "health-history-refresh",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.reload_health_profiles();
                        cx.notify();
                    }),
                ))
                .child(tagged_chip(
                    theme,
                    self.tr("topology.health.compare"),
                    "health-compare",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.compare_health_profiles();
                        cx.notify();
                    }),
                )),
        );
        if let Some(delta) = &self.health_ui.comparison {
            let mut changes = div().flex().flex_col().gap_1();
            for component in delta
                .components
                .iter()
                .filter(|component| component.change != HealthChange::Unchanged)
                .take(20)
            {
                let before = component
                    .before
                    .map(|state| self.tr(state.label_key()))
                    .unwrap_or(self.tr("common.unavailable"));
                let after = component
                    .after
                    .map(|state| self.tr(state.label_key()))
                    .unwrap_or(self.tr("common.unavailable"));
                changes = changes.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(9.0))
                        .text_color(theme.text_muted)
                        .child(
                            div()
                                .w(px(190.0))
                                .text_ellipsis()
                                .child(component.label.clone()),
                        )
                        .child(badge(theme, format!("{before} → {after}"), theme.warning))
                        .child(self.tr(component.change.label_key())),
                );
            }
            history = history.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge(
                                theme,
                                self.tr(delta.from_state.label_key()),
                                Self::health_color(theme, delta.from_state),
                            ))
                            .child("→")
                            .child(badge(
                                theme,
                                self.tr(delta.to_state.label_key()),
                                Self::health_color(theme, delta.to_state),
                            )),
                    )
                    .child(changes),
            );
        }
        if let Some(message) = &self.health_ui.message {
            history = history.child(
                div()
                    .text_size(px(9.0))
                    .text_color(theme.warning)
                    .child(message.clone()),
            );
        }

        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title(theme, self.tr("topology.health")))
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        self.tr("topology.refresh_health"),
                        "topology-health-refresh",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.refresh_health_profile();
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .mt_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(section_title(theme, self.tr("topology.health.history")))
                    .child(history),
            )
            .child(body)
    }

    /// Longitudinal component-count chart over stored configuration
    /// snapshots. Metadata-only and bounded; no database work per frame.
    fn topology_history_chart(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        if self.topology_history.is_empty() {
            return panel(theme).p_3().child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("topology.history_empty")),
            );
        }
        let mut rows: Vec<_> = self.topology_history.iter().collect();
        rows.sort_by_key(|row| (row.observed_at_ms, row.id));
        let points: Vec<hardwarescope::history::SeriesPoint> = rows
            .iter()
            .map(|row| hardwarescope::history::SeriesPoint {
                at_ms: row.observed_at_ms,
                value: Some(row.component_count as f64),
            })
            .collect();
        let first = rows.first().map(|row| row.observed_at_ms).unwrap_or(0);
        let last = rows.last().map(|row| row.observed_at_ms).unwrap_or(0);
        let entity = cx.entity();
        let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
            entity.update(cx, |app, cx| {
                app.handle_chart_event("topology-history", event);
                cx.notify();
            });
        };
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("topology.history")))
            .child(
                div()
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_faint)
                    .child(SharedString::from(format!(
                        "{} {} · {} .. {}",
                        rows.len(),
                        self.tr("word.snapshots"),
                        hardwarescope::model::format_unix_ms_utc(first),
                        hardwarescope::model::format_unix_ms_utc(last)
                    ))),
            )
            .child(interactive_chart(
                theme,
                "topology-history-chart",
                vec![ChartSeries::new(
                    self.tr("topology.history_series").to_string(),
                    points,
                    theme.accent,
                    Unit::Count,
                )],
                140.0,
                self.view.chart_state("topology-history"),
                on_event,
            ))
    }

    pub(crate) fn page_topology(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(page_header(
                theme,
                self.tr("nav.topology"),
                self.tr("topology.subtitle"),
            ))
            .child(self.topology_history_chart(theme, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(self.topology_filter_chips(theme, cx))
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        self.tr("topology.export"),
                        "topology-export",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.export_topology_json();
                            cx.notify();
                        }),
                    )),
            )
            .child(self.health_panel(theme, cx))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(self.topology_tree(theme, cx))
                    .child(self.topology_detail(theme)),
            )
            .child(self.capability_panel(theme))
            .when(!self.topology.limitations.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.text_faint)
                        .child(self.topology.limitations.join(" · ")),
                )
            })
    }
}
