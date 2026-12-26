//! Overview, processor and graphics pages.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn page_overview(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
                            self.tr("chip.pin"),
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
                        self.workspace_label(&workspace.name),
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
                        self.tr("chip.new"),
                        "ws-new",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.create_workspace();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.duplicate"),
                        "ws-dup",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.duplicate_workspace();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.rename"),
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
                        self.tr("chip.delete"),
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
                        if compact {
                            self.tr("chip.compact")
                        } else {
                            self.tr("chip.comfortable")
                        },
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
                        self.tr("chip.compact_window"),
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

    pub(crate) fn dashboard_card(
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
                percent_text(theme, self.snapshot.cpu.total_usage_percent),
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
                percent_text(theme, self.memory_percent()),
                availability_of(self.memory_percent()),
                theme.chart_memory,
            ),
            DashboardCard::SwapUsage => (
                self.tr("overview.swap_usage"),
                percent_text(theme, self.swap_percent()),
                availability_of(self.swap_percent()),
                theme.chart_memory,
            ),
            DashboardCard::GpuUsage => {
                let value = gpu.and_then(|sample| sample.utilization_percent);
                (
                    self.tr("overview.gpu_usage"),
                    percent_text(theme, value),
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
                format!("RX {} · TX {}", rate_text(theme, rx), rate_text(theme, tx)),
                availability_of(rx.or(tx)),
                theme.chart_rx,
            ),
            DashboardCard::StorageActivity => {
                let value = self.storage_utilization();
                (
                    self.tr("overview.storage_activity"),
                    percent_text(theme, value),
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

    pub(crate) fn hardware_summary(&self, theme: &Theme) -> impl IntoElement {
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
            .filter(|interface| !interface.virtual_interface && interface.kind != "loopback")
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
                    .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                format!(
                    "{} {} · {} {}",
                    cpu.physical_cores,
                    self.tr("word.cores"),
                    cpu.logical_processors,
                    self.tr("word.threads")
                ),
            ),
            (
                self.tr("nav.memory"),
                self.size_text(self.inventory.total_memory_bytes),
                format!(
                    "{} {} · {} {}",
                    self.size_text(self.snapshot.memory.available_bytes.unwrap_or(0)),
                    self.tr("word.available"),
                    self.tr("word.swap"),
                    self.size_text(self.snapshot.memory.swap_total_bytes)
                ),
            ),
            (
                self.tr("nav.graphics"),
                gpu_names,
                if drivers.is_empty() {
                    format!("{} {}", self.inventory.gpus.len(), self.tr("word.adapters"))
                } else {
                    format!(
                        "{} {} · {}",
                        self.inventory.gpus.len(),
                        self.tr("word.adapters"),
                        drivers.join(", ")
                    )
                },
            ),
            (
                self.tr("nav.storage"),
                format!(
                    "{} {}",
                    storage_devices.len(),
                    self.tr("overview.physical_devices")
                ),
                self.size_text(storage_capacity),
            ),
            (
                self.tr("nav.network"),
                format!(
                    "{} {}",
                    physical_interfaces.len(),
                    self.tr("overview.physical_interfaces")
                ),
                if physical_interfaces.is_empty() {
                    self.tr("value.unavailable").to_string()
                } else {
                    physical_interfaces.join(", ")
                },
            ),
            (
                self.tr("nav.sensors"),
                format!(
                    "{} {}",
                    self.inventory.sensor_chips.len(),
                    self.tr("overview.hwmon_chips")
                ),
                sensor_chips.join(", "),
            ),
            (
                self.tr("nav.motherboard"),
                self.inventory
                    .dmi
                    .board_name
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
                self.inventory
                    .dmi
                    .bios_version
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").to_string()),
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

    pub(crate) fn page_processor(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let cpu = &self.inventory.cpu;
        let rows = vec![
            (
                self.tr("cpu.model"),
                cpu.model_name
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                self.tr("cpu.vendor"),
                cpu.vendor
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (self.tr("cpu.architecture"), cpu.architecture.clone(), true),
            (
                self.tr("cpu.family"),
                cpu.family
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.model_id"),
                cpu.model
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.stepping"),
                cpu.stepping
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.microcode"),
                cpu.microcode
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                    self.tr("value.unavailable").into()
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
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.governor"),
                cpu.governor
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.min_frequency"),
                cpu.min_frequency_hz
                    .map(|v| Unit::Hertz.format(v))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.max_frequency"),
                cpu.max_frequency_hz
                    .map(|v| Unit::Hertz.format(v))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                self.tr("cpu.virtualization"),
                if cpu.virtualization_supported {
                    "yes".into()
                } else {
                    self.tr("value.unavailable").into()
                },
                false,
            ),
        ];
        let cache_rows = if cpu.caches.is_empty() {
            empty_state(theme, self.tr("cpu.no_caches")).into_any_element()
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
                                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_faint)
                                .child(format!(
                                    "{}: {}",
                                    self.tr("word.shared"),
                                    cache
                                        .shared_cpu_list
                                        .clone()
                                        .unwrap_or_else(|| self.tr("value.unavailable").into())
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
                            .child(percent_text(theme, value)),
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
            self.tr("value.unavailable").to_string()
        } else {
            format!(
                "{} ({} {})",
                cpu.flags
                    .iter()
                    .take(48)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · "),
                cpu.flags.len(),
                self.tr("word.total")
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
            .child(self.cpu_frequency_panel(theme))
            .child(self.cpu_throttle_panel(theme))
            .child(self.cpu_vulnerability_panel(theme))
            .child(self.cpu_thermal_panel(theme))
            .child(self.panel_with(theme, "cpu.cache", None, cache_rows))
            .child(self.panel_with(
                theme,
                "cpu.per_core",
                Some(format!(
                    "{} {}",
                    self.tr("word.avg"),
                    percent_text(theme, self.snapshot.cpu.total_usage_percent)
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
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            "threads",
                            load.total_threads
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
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

    pub(crate) fn page_graphics(&self, theme: &Theme) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_4();
        if self.inventory.gpus.is_empty() {
            list = list.child(empty_state(theme, self.tr("gpu.no_adapters")));
        }
        for gpu in &self.inventory.gpus {
            let sample = self.snapshot.gpus.iter().find(|sample| sample.id == gpu.id);
            let rows = vec![
                (
                    "gpu.driver",
                    gpu.driver
                        .clone()
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.driver_version",
                    gpu.driver_version
                        .clone()
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.dedicated_memory",
                    bytes_text(theme, gpu.dedicated_memory_bytes),
                    false,
                ),
                (
                    "gpu.shared_memory",
                    bytes_text(theme, gpu.shared_memory_bytes),
                    false,
                ),
                (
                    "gpu.pcie_link",
                    gpu.pcie_link
                        .clone()
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.performance_state",
                    sample
                        .and_then(|s| s.performance_state.clone())
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.graphics_clock",
                    sample
                        .and_then(|s| s.graphics_clock_hz)
                        .map(|v| Unit::Hertz.format(v))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.memory_clock",
                    sample
                        .and_then(|s| s.memory_clock_hz)
                        .map(|v| Unit::Hertz.format(v))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.fan",
                    sample
                        .and_then(|s| s.fan_rpm)
                        .map(|v| Unit::Rpm.format(v))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "gpu.vram",
                    sample
                        .and_then(|s| s.vram_used_bytes.zip(s.vram_total_bytes))
                        .map(|(used, total)| {
                            format!(
                                "{} / {}",
                                bytes_text(theme, Some(used)),
                                bytes_text(theme, Some(total))
                            )
                        })
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                                            .child(percent_text(theme, utilization)),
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
                                            .child(percent_text(theme, memory_utilization)),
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
}
