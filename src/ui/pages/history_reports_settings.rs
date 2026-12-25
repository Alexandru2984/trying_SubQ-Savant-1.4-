//! History, reports and settings pages.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn page_history(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = self.recording.is_some();
        let database_size = self
            .storage
            .as_ref()
            .map(|storage| storage.usage_bytes())
            .unwrap_or(0);
        let mut sessions = div().flex().flex_col();
        if self.sessions.is_empty() {
            sessions = sessions.child(empty_state(
                theme,
                self.tr(
                    match hardwarescope::ui_state::ViewState::history_empty_kind(
                        self.storage.is_some(),
                        self.sessions.len(),
                    ) {
                        hardwarescope::ui_state::EmptyKind::Unavailable => {
                            "history.storage_unavailable"
                        }
                        _ => "history.no_sessions",
                    },
                ),
            ));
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
                            .child(format!(
                                "{} {}",
                                session.sample_count,
                                self.tr("word.samples")
                            )),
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
                        self.tr("chip.open"),
                        format!("open-{id}"),
                        self.analysis.session_id == Some(id),
                        cx.listener(move |app, _, _, cx| {
                            app.open_recording(id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.name"),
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
                        self.tr("chip.description"),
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
                            self.tr("chip.delete")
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
                                format!(
                                    "{} {}",
                                    self.settings.recording_retention_days,
                                    self.tr("word.days")
                                ),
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
                                            "{}: {} {} · {} {}",
                                            self.tr("history.eligible"),
                                            preview.sessions.len(),
                                            self.tr("history.session_count"),
                                            preview.total_samples,
                                            self.tr("history.sample_count")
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
                    .child(self.history_aggregate_panel(theme, cx))
            })
            .when(!recording, |this| {
                this.child(self.recording_metric_config(theme, cx))
            })
            .child(
                self.panel_with(
                    theme,
                    "history.sessions",
                    Some(format!(
                        "{} {} · {} {}/{}",
                        self.sessions.len(),
                        self.tr("word.total"),
                        self.tr("word.page"),
                        page + 1,
                        pages
                    )),
                    div().flex().flex_col().gap_2().child(sessions).child(
                        div()
                            .flex()
                            .gap_2()
                            .child(chip(
                                theme,
                                self.tr("chip.previous"),
                                false,
                                cx.listener(|app, _, _, cx| {
                                    app.view.history_page = app.view.history_page.saturating_sub(1);
                                    cx.notify();
                                }),
                            ))
                            .child(chip(
                                theme,
                                self.tr("chip.next"),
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

    pub(crate) fn page_reports(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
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

    pub(crate) fn page_settings(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
                7 => format!(
                    "{} {}",
                    self.settings.recording_retention_days,
                    self.tr("word.days")
                ),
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
                                9 => app.toggle_sidebar(),
                                10 => app.toggle_notifications(),
                                _ => {}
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
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.metric"),
                        format!("alert-metric-{index}"),
                        false,
                        cx.listener(move |app, _, _, cx| {
                            app.cycle_alert_metric(index);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        rule.sensor_id
                            .as_ref()
                            .map(|id| id.rsplit(':').next().unwrap_or(id).to_string())
                            .unwrap_or_else(|| "AGG".to_string()),
                        format!("alert-bind-{index}"),
                        rule.sensor_id.is_some(),
                        cx.listener(move |app, _, _, cx| {
                            app.cycle_alert_binding(index);
                            cx.notify();
                        }),
                    ))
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
            .child(self.panel_with(theme, "compact.title", None, {
                let mut chips = div().flex().flex_wrap().gap_2();
                for metric in hardwarescope::config::CompactMetric::ALL {
                    let active = self.settings.compact_metrics.contains(&metric);
                    chips = chips.child(tagged_chip(
                        theme,
                        self.tr(metric.label_key()),
                        format!("compact-metric-{}", metric.slug()),
                        active,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_compact_metric(metric);
                            cx.notify();
                        }),
                    ));
                }
                chips
            }))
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
