//! Historical analysis panel and the command palette.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn history_analysis_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
        let extra_colors = [theme.chart_disk, theme.chart_gpu];
        let extra_labels = ["C", "D"];
        for (index, (_, series, _)) in analysis.extra.iter().enumerate().take(2) {
            if !series.is_empty() {
                chart_series.push((series.clone(), extra_colors[index]));
                legend.push((extra_labels[index], extra_colors[index]));
            }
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
        let mut extra_choices = div().flex().flex_wrap().gap_2();
        for row in self
            .sessions
            .iter()
            .filter(|row| {
                Some(row.id) != analysis.session_id && Some(row.id) != analysis.compare_session_id
            })
            .take(8)
        {
            let id = row.id;
            let active = analysis.extra_compare_ids.contains(&id);
            extra_choices = extra_choices.child(tagged_chip(
                theme,
                format!("#{id} {}", row.label),
                format!("cmp-extra-{id}"),
                active,
                cx.listener(move |app, _, _, cx| {
                    app.toggle_extra_comparison(id);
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
                            .child(section_title(
                                theme,
                                format!("{} #{session}", self.tr("history.recording_number")),
                            ))
                            .when(
                                analysis.compare_session_id.is_some()
                                    && analysis.selected_metric.is_some(),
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
                            )
                            .when(analysis.loading, |this| {
                                this.child(badge(theme, self.tr("common.loading"), theme.accent))
                            }),
                    )
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.close"),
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
            .when_some(self.selected_range_statistics(), |this, stats| {
                let value = |v: Option<f64>| {
                    v.map(|v| format!("{v:.4}"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into())
                };
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_title(theme, self.tr("analysis.selected_range")))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .text_size(px(9.5))
                                .font_family(theme.mono_font.clone())
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.samples"),
                                    stats.samples
                                ))
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.valid"),
                                    stats.valid
                                ))
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.missing"),
                                    stats.missing
                                ))
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.min"),
                                    value(stats.min)
                                ))
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.max"),
                                    value(stats.max)
                                ))
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.mean"),
                                    value(stats.mean)
                                ))
                                .child(format!(
                                    "{} {}",
                                    self.tr("analysis.stat.median"),
                                    value(stats.median)
                                ))
                                .child(format!("p95 {}", value(stats.p95)))
                                .child(format!("p99 {}", value(stats.p99))),
                        )
                        .child(
                            div()
                                .text_size(px(9.0))
                                .text_color(theme.text_faint)
                                .child(self.tr("analysis.selection_hint")),
                        ),
                )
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
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("common.max"),
                            summary
                                .max
                                .map(|v| Unit::Count.format(v))
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("common.avg"),
                            summary
                                .average
                                .map(|v| format!("{v:.4}"))
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        )),
                )
            })
            .when(analysis.compare_session_id.is_some(), |this| {
                let mut recordings = vec![
                    (session, analysis.series.clone()),
                    (
                        analysis.compare_session_id.unwrap_or(0),
                        analysis.compare_series.clone(),
                    ),
                ];
                for (id, series, _) in &analysis.extra {
                    recordings.push((*id, series.clone()));
                }
                let stats = hardwarescope::analytics::compare_recordings(&recordings, None);
                let differences = hardwarescope::analytics::differences_from_baseline(&stats);
                let mut rows = div().flex().flex_col().gap_1();
                for (entry, difference) in stats.iter().zip(differences.iter()) {
                    let value =
                        |v: Option<f64>| v.map(|v| format!("{v:.3}")).unwrap_or_else(|| "-".into());
                    rows = rows.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .text_size(px(9.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(
                                div()
                                    .w(px(60.0))
                                    .text_color(theme.accent)
                                    .child(format!("#{}", entry.recording_id)),
                            )
                            .child(format!("min {}", value(entry.stats.min)))
                            .child(format!("max {}", value(entry.stats.max)))
                            .child(format!(
                                "{} {}",
                                self.tr("word.mean"),
                                value(entry.stats.mean)
                            ))
                            .child(format!("p95 {}", value(entry.stats.p95)))
                            .child(format!(
                                "{} {}",
                                self.tr("word.delta_mean"),
                                difference
                                    .mean_percent
                                    .map(|v| format!("{v:+.1} %"))
                                    .unwrap_or_else(|| "-".into())
                            ))
                            .child(format!(
                                "Δmax {}",
                                difference
                                    .max_absolute
                                    .map(|v| format!("{v:+.3}"))
                                    .unwrap_or_else(|| "-".into())
                            )),
                    );
                }
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(section_title(theme, self.tr("history.multi_comparison")))
                        .child(rows),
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
                    .child(extra_choices),
            )
            .when_some(analysis.compare_summary.clone(), |this, summary| {
                let rows = comparison_rows(theme, analysis.summary.as_ref(), &summary);
                let mut table = div().flex().flex_col().gap_1();
                table = table.child(
                    div()
                        .flex()
                        .gap_4()
                        .text_size(px(9.0))
                        .text_color(theme.text_faint)
                        .child(div().w(px(90.0)).child(self.tr("history.statistic")))
                        .child(div().w(px(120.0)).child("A"))
                        .child(div().w(px(120.0)).child("B"))
                        .child(div().child("Δ")),
                );
                for (label, a, b, delta) in rows {
                    table = table.child(
                        div()
                            .flex()
                            .gap_4()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_muted)
                            .child(div().w(px(90.0)).child(self.tr(label)))
                            .child(div().w(px(120.0)).child(a))
                            .child(div().w(px(120.0)).child(b))
                            .child(div().child(delta)),
                    );
                }
                this.child(table)
            })
    }

    pub(crate) fn history_aggregate_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let session = self.analysis.session_id.unwrap_or(0);
        let available = self
            .storage
            .as_ref()
            .and_then(|storage| storage.aggregate_resolutions(session).ok())
            .unwrap_or_default();
        let mut chips = div().flex().flex_wrap().gap_2();
        for resolution in hardwarescope::storage::DEFAULT_AGGREGATE_RESOLUTIONS_MS {
            let is_available = available.contains(&resolution);
            chips = chips.child(tagged_chip(
                theme,
                format!("{} s", resolution / 1000),
                format!("agg-{resolution}"),
                is_available,
                cx.listener(move |app, _, _, cx| {
                    app.build_history_aggregates(resolution);
                    cx.notify();
                }),
            ));
        }
        self.panel_with(
            theme,
            self.tr("history.aggregates"),
            Some(format!("#{session}")),
            div().flex().flex_col().gap_2().child(chips).child(
                div().text_size(px(9.5)).text_color(theme.text_faint).child(
                    if available.is_empty() {
                        self.tr("history.aggregates.none")
                    } else {
                        self.tr("history.aggregates.hint")
                    },
                ),
            ),
        )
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
                this.child(empty_state(theme, self.tr("palette.no_match")))
            })
    }
}
