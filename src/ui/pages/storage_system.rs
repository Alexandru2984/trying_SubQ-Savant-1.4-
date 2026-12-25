//! Storage health, SMART presentation, recording configuration and the
//! System page.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn storage_health_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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

    pub(crate) fn smart_table(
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
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.power_cycles",
                data.power_cycles
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.unsafe_shutdowns",
                data.unsafe_shutdowns
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.media_errors",
                data.media_errors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.error_log",
                data.error_log_entries
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.critical_warning",
                data.critical_warning
                    .map(|v| format!("0x{v:02x}"))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.available_spare",
                data.available_spare_percent
                    .map(|v| format!("{v:.0} %"))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.spare_threshold",
                data.available_spare_threshold_percent
                    .map(|v| format!("{v:.0} %"))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.percentage_used",
                data.percentage_used
                    .map(|v| format!("{v:.0} %"))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.host_read",
                data.host_read_bytes
                    .map(|v| Unit::Bytes.format(v as f64))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.host_written",
                data.host_written_bytes
                    .map(|v| Unit::Bytes.format(v as f64))
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.reallocated",
                data.reallocated_sectors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.pending",
                data.pending_sectors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.uncorrectable",
                data.uncorrectable_sectors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "smart.crc_errors",
                data.interface_crc_errors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
                                "{age}{} · {} · {}",
                                self.tr("word.seconds_ago"),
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

    pub(crate) fn recording_metric_config(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(self.tr("history.recording_name")),
                    )
                    .child({
                        let cursor = self.view.recording_name.cursor;
                        let mut rendered = self.view.recording_name.text.clone();
                        if self.view.recording_name_focused {
                            rendered.insert(cursor.min(rendered.len()), '▌');
                        }
                        div()
                            .id("recording-name")
                            .debug_selector(|| "recording-name".to_string())
                            .flex_1()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(theme.surface_alt)
                            .border_1()
                            .border_color(if self.view.recording_name_focused {
                                theme.accent
                            } else {
                                theme.border
                            })
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .cursor_text()
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.view.recording_name_focused = true;
                                window.focus(&app.focus_handle, cx);
                                cx.notify();
                            }))
                            .child(rendered)
                    }),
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

    pub(crate) fn page_system(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let os = &self.inventory.os;
        let rows = vec![
            (
                "system.os",
                os.name
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.os_version",
                os.version
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            (
                "system.kernel",
                os.kernel
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                true,
            ),
            ("system.architecture", os.architecture.clone(), true),
            (
                "system.desktop",
                os.desktop
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.session",
                os.session_type
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
                false,
            ),
            (
                "system.boot_mode",
                self.inventory
                    .dmi
                    .boot_mode
                    .clone()
                    .unwrap_or_else(|| self.tr("value.unavailable").into()),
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
            .child(page_header(
                theme,
                self.tr("nav.system"),
                self.tr("system.subtitle"),
            ))
            .child(self.snapshot_panel(theme, cx))
            .child(self.kv_panel(theme, "nav.system", rows))
    }
}
