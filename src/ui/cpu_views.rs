//! Processor diagnostics: topology, idle states, throttle counters,
//! vulnerability mitigations and reported thermal limits.
//!
//! All data is read-only and comes from collectors; these views never touch
//! `/proc` or `/sys` directly.

use gpui::{
    Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};

use hardwarescope::model::{Availability, Unit};

use crate::app::HardwareScopeApp;
use crate::ui::components::{availability_badge, badge, bar, empty_state, kv, section_title};
use crate::ui::page_helpers::{availability_of, kv_value, percent_text};
use crate::ui::theme::Theme;

impl HardwareScopeApp {
    pub(crate) fn cpu_topology_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let topology = &self.inventory.cpu.topology;
        let selected = self.view.selected_cpu;
        let mut body = div().flex().flex_col().gap_3();
        for package in &topology.packages {
            let mut cores = div().flex().flex_wrap().gap_2();
            for core in &package.cores {
                let mut siblings = div().flex().items_center().gap_1();
                for cpu in &core.siblings {
                    let cpu_id = *cpu;
                    let is_selected = selected == Some(cpu_id);
                    let offline = topology.offline_cpus.contains(&cpu_id);
                    siblings = siblings.child(
                        div()
                            .id(SharedString::from(format!("cpu-{cpu_id}")))
                            .debug_selector(move || format!("cpu-{cpu_id}"))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if is_selected {
                                theme.accent
                            } else if offline {
                                theme.surface_hover
                            } else {
                                theme.surface_alt
                            })
                            .text_size(px(10.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(if is_selected {
                                theme.bg
                            } else if offline {
                                theme.text_faint
                            } else {
                                theme.text
                            })
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.view.selected_cpu = Some(cpu_id);
                                cx.notify();
                            }))
                            .child(format!("cpu{cpu_id}")),
                    );
                }
                cores = cores.child(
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
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_muted)
                                        .child(format!("core {}", core.id)),
                                )
                                .when_some(core.core_class.clone(), |this, class| {
                                    this.child(badge(theme, class, theme.accent))
                                }),
                        )
                        .child(siblings)
                        .when_some(core.numa_node, |this, node| {
                            this.child(
                                div()
                                    .text_size(px(9.0))
                                    .text_color(theme.text_faint)
                                    .child(format!("NUMA {node}")),
                            )
                        }),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!("{} {}", self.tr("cpu.package"), package.id)),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_faint)
                                    .child(format!("{} cores", package.cores.len())),
                            ),
                    )
                    .child(cores),
            );
        }
        if !topology.offline_cpus.is_empty() {
            body = body.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.warning)
                    .child(format!(
                        "{}: {}",
                        self.tr("cpu.offline"),
                        topology
                            .offline_cpus
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )),
            );
        }
        if let Some(cpu) = selected {
            let core = topology
                .packages
                .iter()
                .flat_map(|package| package.cores.iter().map(move |core| (package.id, core)))
                .find(|(_, core)| core.siblings.contains(&cpu));
            let live = self
                .snapshot
                .cpu
                .per_core
                .iter()
                .find(|sample| sample.id == cpu);
            let (usage, availability) = match live {
                Some(sample) => (sample.usage_percent, availability_of(sample.usage_percent)),
                None => (None, Availability::NotSampled),
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(format!("cpu{cpu}")),
                    )
                    .child(kv(
                        theme,
                        "cpu.packages",
                        core.map(|(package, _)| package.to_string())
                            .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        "cpu.cores",
                        core.map(|(_, core)| core.id.to_string())
                            .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        "cpu.numa_nodes",
                        core.and_then(|(_, core)| core.numa_node)
                            .map(|node| node.to_string())
                            .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        "cpu.siblings",
                        core.map(|(_, core)| {
                            core.siblings
                                .iter()
                                .map(u32::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                        true,
                    ))
                    .child(kv(
                        theme,
                        "overview.cpu_usage",
                        percent_text(theme, usage),
                        true,
                    ))
                    .child(kv(
                        theme,
                        "overview.cpu_frequency",
                        live.and_then(|sample| sample.frequency_hz)
                            .map(|value| Unit::Hertz.format(value))
                            .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                        true,
                    ))
                    .child(div().pt_1().child(availability_badge(theme, availability))),
            );
        }

        // NUMA summary.
        let mut nodes: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
        for package in &topology.packages {
            for core in &package.cores {
                if let Some(node) = core.numa_node {
                    nodes
                        .entry(node)
                        .or_default()
                        .extend(core.siblings.iter().copied());
                }
            }
        }
        if !nodes.is_empty() {
            let mut numa = div().flex().flex_wrap().gap_3();
            for (node, mut cpus) in nodes {
                cpus.sort_unstable();
                cpus.dedup();
                numa = numa.child(kv_value(
                    theme,
                    format!("NUMA {node}"),
                    cpus.iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                ));
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(section_title(theme, self.tr("cpu.numa_view")))
                    .child(numa),
            );
        }

        self.panel_with(theme, self.tr("cpu.topology"), None, body)
    }

    pub(crate) fn cpu_frequency_panel(&self, theme: &Theme) -> impl IntoElement {
        let mut rows = div().flex().flex_col();
        if self.snapshot.cpu.frequency_residency.is_empty() {
            rows = rows.child(empty_state(theme, self.tr("common.unsupported")));
        }
        for residency in &self.snapshot.cpu.frequency_residency {
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(110.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(Unit::Hertz.format(residency.frequency_hz)),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.accent)
                            .child(percent_text(theme, residency.residency_percent)),
                    )
                    .child(div().flex_1().child(bar(
                        theme,
                        residency.residency_percent.map(|value| value / 100.0),
                        theme.chart_cpu,
                    )))
                    .child(
                        div()
                            .w(px(90.0))
                            .text_right()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(
                                residency
                                    .delta_ms
                                    .map(|value| format!("{value:.0} ms"))
                                    .unwrap_or_default(),
                            ),
                    ),
            );
        }
        self.panel_with(
            theme,
            self.tr("cpu.frequency_residency"),
            None,
            div().flex().flex_col().gap_2().child(rows).child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("cpu.frequency_note")),
            ),
        )
    }

    pub(crate) fn cpu_idle_panel(&self, theme: &Theme) -> impl IntoElement {
        let idle = &self.snapshot.cpu_idle;
        let mut table = div().flex().flex_col();
        if idle.states.is_empty() {
            table = table.child(empty_state(theme, self.tr("common.unsupported")));
        } else {
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(div().w(px(70.0)).child(self.tr("cpu.idle_states")))
                    .child(div().w(px(70.0)).child(self.tr("cpu.exit_latency")))
                    .child(div().w(px(90.0)).child(self.tr("cpu.residency")))
                    .child(div().w(px(80.0)).child(self.tr("cpu.usage_count")))
                    .child(div().flex_1()),
            );
            for state in &idle.states {
                table = table.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .w(px(70.0))
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.5))
                                .text_color(theme.text)
                                .child(state.name.clone()),
                        )
                        .child(
                            div()
                                .w(px(70.0))
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(
                                    state
                                        .exit_latency_us
                                        .map(|value| format!("{value} µs"))
                                        .unwrap_or_else(|| {
                                            self.tr("value.unavailable").to_string()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w(px(90.0))
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.0))
                                .text_color(theme.accent)
                                .child(percent_text(theme, state.residency_percent)),
                        )
                        .child(
                            div()
                                .w(px(80.0))
                                .font_family(theme.mono_font.clone())
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(
                                    state
                                        .usage_delta
                                        .map(|value| value.to_string())
                                        .unwrap_or_else(|| {
                                            self.tr("value.unavailable").to_string()
                                        }),
                                ),
                        )
                        .child(div().flex_1()),
                );
            }
        }
        self.panel_with(
            theme,
            self.tr("cpu.idle_states"),
            idle.driver.clone(),
            div().flex().flex_col().gap_2().child(table).child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("cpu.idle_note")),
            ),
        )
    }

    pub(crate) fn cpu_throttle_panel(&self, theme: &Theme) -> impl IntoElement {
        let throttle = &self.snapshot.throttling;
        let mut body = div().flex().flex_col().gap_2();
        body = body.child(availability_badge(theme, throttle.availability));
        if throttle.availability.is_available() {
            body = body.child(
                div().flex().items_center().gap_4().child(kv_value(
                    theme,
                    self.tr("cpu.package_throttle"),
                    throttle
                        .package_count
                        .map(|value| {
                            format!("{} (+{})", value, throttle.package_delta.unwrap_or(0))
                        })
                        .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                )),
            );
            let mut cores = div().flex().flex_wrap().gap_2();
            for core in throttle.per_core.iter().take(16) {
                cores = cores.child(kv_value(
                    theme,
                    format!("cpu{}", core.id),
                    format!("{} (+{})", core.count, core.delta.unwrap_or(0)),
                ));
            }
            body = body.child(cores);
        }
        body = body.child(
            div()
                .text_size(px(10.0))
                .text_color(theme.text_faint)
                .child(self.tr("cpu.throttle_note")),
        );
        self.panel_with(theme, self.tr("cpu.throttling"), None, body)
    }

    pub(crate) fn cpu_vulnerability_panel(&self, theme: &Theme) -> impl IntoElement {
        use hardwarescope::platform::linux::cpu_diag::{
            VulnerabilityClass, classify_vulnerability,
        };

        let mut list = div().flex().flex_col();
        if self.inventory.cpu.vulnerabilities.is_empty() {
            list = list.child(empty_state(theme, self.tr("common.unsupported")));
        }
        for entry in &self.inventory.cpu.vulnerabilities {
            let class = classify_vulnerability(&entry.status);
            let color = match class {
                VulnerabilityClass::NotAffected => theme.success,
                VulnerabilityClass::Mitigated => theme.accent,
                VulnerabilityClass::Vulnerable => theme.danger,
                VulnerabilityClass::Unknown => theme.warning,
            };
            list = list.child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(160.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(entry.name.clone()),
                    )
                    .child(div().w(px(110.0)).child(badge(
                        theme,
                        self.tr(class.label_key()),
                        color,
                    )))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(entry.status.clone()),
                    ),
            );
        }
        self.panel_with(
            theme,
            "cpu.vulnerabilities",
            None,
            div().flex().flex_col().gap_2().child(list).child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("cpu.security_note")),
            ),
        )
    }

    pub(crate) fn cpu_thermal_panel(&self, theme: &Theme) -> impl IntoElement {
        let mut list = div().flex().flex_col();
        if self.inventory.thermal_limits.is_empty() {
            list = list.child(empty_state(theme, self.tr("common.unsupported")));
        }
        for limit in &self.inventory.thermal_limits {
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
                            .w(px(170.0))
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(limit.zone.clone()),
                    )
                    .child(
                        div()
                            .w(px(100.0))
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(limit.kind.clone()),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.temperature_text(limit.celsius)),
                    ),
            );
        }
        self.panel_with(
            theme,
            "cpu.thermal_limits",
            None,
            div().flex().flex_col().gap_2().child(list).child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("cpu.thermal_note")),
            ),
        )
    }
}
