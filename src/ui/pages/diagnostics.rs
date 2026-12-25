//! Hardware snapshot panel and the diagnostic center page.

use super::*;
use crate::ui::charts::{ChartSeries, interactive_chart};

impl HardwareScopeApp {
    pub(crate) fn snapshot_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
                                saved.format_version,
                                hardwarescope::model::format_unix_ms_utc(saved.created_at_ms)
                            )),
                    )
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.select"),
                        format!("snap-select-{index}"),
                        selected,
                        cx.listener(move |app, _, _, cx| {
                            app.toggle_snapshot_selection(id);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.name"),
                        format!("snap-name-{index}"),
                        self.view
                            .snapshot_edit
                            .as_ref()
                            .is_some_and(|edit| edit.id == id && edit.field == SessionField::Name),
                        cx.listener(move |app, _, window, cx| {
                            app.start_snapshot_edit(id, SessionField::Name);
                            window.focus(&app.focus_handle, cx);
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.description"),
                        format!("snap-desc-{index}"),
                        self.view.snapshot_edit.as_ref().is_some_and(|edit| {
                            edit.id == id && edit.field == SessionField::Description
                        }),
                        cx.listener(move |app, _, window, cx| {
                            app.start_snapshot_edit(id, SessionField::Description);
                            window.focus(&app.focus_handle, cx);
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
            if let Some(edit) = &self.view.snapshot_edit
                && edit.id == id
            {
                list = list.child(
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
        let summary = self
            .snapshot_comparison
            .as_ref()
            .map(|(_, _, comparison)| {
                format!(
                    "{} {} · {} {} · {} {}",
                    comparison.added.len(),
                    self.tr("word.added"),
                    comparison.removed.len(),
                    self.tr("word.removed"),
                    comparison.changed.len(),
                    self.tr("word.changed")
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
                    ))
                    .child(action_button(
                        theme,
                        self.tr("snapshot.import"),
                        cx.listener(|app, _, _, cx| {
                            app.prompt_snapshot_import(cx);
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

    /// Live CPU/pressure context chart. Series come from the bounded in-memory
    /// histories; nothing is queried while rendering.
    fn live_context_chart(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut series = Vec::new();
        for (id, label) in [
            ("cpu.usage.total", self.tr("diagnostics.cpu_usage")),
            ("cpu.usage.iowait", self.tr("diagnostics.cpu_iowait")),
            (
                "memory.pressure.some",
                self.tr("diagnostics.memory_pressure"),
            ),
        ] {
            if let Some(history) = self.histories.get(id) {
                let points: Vec<hardwarescope::history::SeriesPoint> =
                    history.points().copied().collect();
                if !points.is_empty() {
                    series.push(ChartSeries::new(
                        label.to_string(),
                        points,
                        theme.accent,
                        Unit::Percent,
                    ));
                }
            }
        }
        if series.is_empty() {
            return panel(theme).p_3().child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("diagnostics.live_chart_empty")),
            );
        }
        let entity = cx.entity();
        let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
            entity.update(cx, |app, cx| {
                app.handle_chart_event("diagnostics-live", event);
                cx.notify();
            });
        };
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("diagnostics.live_chart")))
            .child(interactive_chart(
                theme,
                "diagnostics-live-chart",
                series,
                140.0,
                self.view.chart_state("diagnostics-live"),
                on_event,
            ))
    }

    pub(crate) fn timeline_panel(&self, theme: &Theme) -> impl IntoElement {
        let query = self.view.search.text.clone();
        let events = self.timeline.search(&query);
        let mut rows = div().flex().flex_col();
        if events.is_empty() {
            rows = rows.child(empty_state(theme, self.tr("timeline.empty")));
        }
        for event in events.into_iter().take(40) {
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_size(px(9.5))
                    .child(
                        div()
                            .w(px(80.0))
                            .text_color(theme.accent)
                            .child(event.kind.label().to_string()),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(hardwarescope::model::format_unix_ms_utc(event.at_ms)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.text_muted)
                            .text_ellipsis()
                            .child(event.text.clone()),
                    )
                    .child(
                        div()
                            .w(px(140.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .text_ellipsis()
                            .child(event.metric.clone().unwrap_or_default()),
                    ),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("timeline.title")))
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("timeline.hint")),
            )
            .child(rows)
    }

    /// Merged system-event, finding and profile-revision timeline.
    ///
    /// All data comes from in-memory state; no database query runs while
    /// rendering. Entries are bounded and filtered by the global search text.
    pub(crate) fn merged_timeline_panel(&self, theme: &Theme) -> impl IntoElement {
        use hardwarescope::system_events::TimelineCertainty;

        let timeline = self.diagnostic_timeline();
        let query = self.view.search.text.trim().to_ascii_lowercase();
        let matching: Vec<_> = timeline
            .entries
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.title.to_ascii_lowercase().contains(&query)
                    || entry.detail.to_ascii_lowercase().contains(&query)
                    || entry.source.to_ascii_lowercase().contains(&query)
                    || entry.kind.slug().contains(&query)
            })
            .collect();
        let mut rows = div().flex().flex_col();
        if matching.is_empty() {
            rows = rows.child(empty_state(theme, self.tr("timeline.merged_empty")));
        }
        for entry in matching.iter().rev().take(40) {
            let color = match entry.certainty {
                TimelineCertainty::Observed => theme.text_muted,
                TimelineCertainty::Derived => theme.accent,
                TimelineCertainty::Associated => theme.warning,
                TimelineCertainty::Uncertain => theme.danger,
            };
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_size(px(9.5))
                    .child(
                        div()
                            .w(px(150.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(hardwarescope::model::format_unix_ms_utc(entry.at_ms)),
                    )
                    .child(
                        div()
                            .w(px(95.0))
                            .text_color(theme.text_faint)
                            .child(entry.kind.slug().to_string()),
                    )
                    .child(
                        div()
                            .w(px(70.0))
                            .text_color(color)
                            .child(entry.certainty.slug().to_string()),
                    )
                    .child(div().flex_1().min_w_0().text_color(theme.text_muted).child(
                        SharedString::from(format!("{} · {}", entry.title, entry.detail)),
                    ))
                    .child(
                        div()
                            .w(px(90.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{} · ev {}",
                                entry.source,
                                entry.evidence.len()
                            ))),
                    ),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("timeline.merged_title")))
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("timeline.merged_hint")),
            )
            .child(
                div()
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_faint)
                    .child(SharedString::from(format!(
                        "{} {} · {} {} · {} {} · {} {}",
                        timeline.entries.len(),
                        self.tr("timeline.count.entries"),
                        matching.len().min(40),
                        self.tr("timeline.count.shown"),
                        self.tr("timeline.count.clock"),
                        timeline.alignment.clock_discontinuities,
                        self.tr("timeline.count.uncertain"),
                        timeline.alignment.uncertain
                    ))),
            )
            .child(rows)
    }

    pub(crate) fn page_diagnostics(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use hardwarescope::diagnostics::{
            DiagnosticAvailability, DiagnosticCategory, ObservationState, count_by_severity,
        };

        let filter = self.view.diagnostic_filter;
        let history = &self.diagnostics.history;
        let (info, warning, critical) = count_by_severity(history);

        let mut filters = div().flex().flex_wrap().gap_2().child(tagged_chip(
            theme,
            self.tr("chip.all"),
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
                                    self.tr("chip.acknowledge"),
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
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(self.tr(observation.recommendation_key)),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} · {}{} · {} · {}",
                                hardwarescope::model::format_unix_ms_utc(observation.timestamp_ms),
                                observation.source,
                                observation
                                    .device
                                    .as_deref()
                                    .map(|device| format!(" · {device}"))
                                    .unwrap_or_default(),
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
            .child(self.live_context_chart(theme, cx))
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
            .child(self.evidence_panel(theme, cx))
            .child(self.merged_timeline_panel(theme))
            .child(self.timeline_panel(theme))
    }

    /// Evidence-driven findings over the loaded behavioral profiles.
    ///
    /// This is a bounded, deterministic evaluation of the latest stored
    /// revisions; it is not a hardware certification.
    fn evidence_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let profiles = self.diagnostic_profiles();
        let report = self.diagnostic_evidence_report();
        let mut body = div().flex().flex_col().gap_2();

        if profiles.is_empty() {
            body = body
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(self.tr("diagnostics.evidence_no_profiles")),
                )
                .child(tagged_chip(
                    theme,
                    self.tr("diagnostics.evidence_load"),
                    "diagnostics-evidence-load",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.profiles.request(app.database_path.clone());
                        cx.notify();
                    }),
                ));
        }
        if report.findings.is_empty() && report.abstentions.is_empty() {
            body = body.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("diagnostics.evidence_empty")),
            );
        }
        for finding in &report.findings {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_size(px(10.5)).text_color(theme.text).child(
                        SharedString::from(format!(
                            "{} · {} · {} {}",
                            finding.rule_id,
                            finding.component,
                            self.tr("word.confidence"),
                            finding.confidence.level.slug()
                        )),
                    ))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(finding.candidate.summary.clone())),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{} {} · {} {} · {} {}",
                                finding.supporting.len(),
                                self.tr("word.supporting"),
                                finding.contradicting.len(),
                                self.tr("word.contradicting"),
                                finding.missing.len(),
                                self.tr("word.missing")
                            ))),
                    )
                    .children(finding.limitations.iter().take(2).map(|limitation| {
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(SharedString::from(limitation.clone()))
                    })),
            );
        }
        for abstention in &report.abstentions {
            body = body.child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                SharedString::from(format!("{} · {}", abstention.rule_id, abstention.rationale)),
            ));
        }

        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(card_header(
                theme,
                self.tr("diagnostics.evidence"),
                Some(format!("{}", report.findings.len())),
            ))
            .when(!report.findings.is_empty(), |this| {
                this.child(tagged_chip(
                    theme,
                    self.tr("diagnostics.evidence_record"),
                    "diagnostics-evidence-record",
                    false,
                    cx.listener(|app, _, _, cx| {
                        let count = app.record_diagnostic_findings();
                        app.status_message =
                            format!("{} {count}", app.tr("diagnostics.evidence_recorded"));
                        cx.notify();
                    }),
                ))
            })
            .child(body)
    }

    // --------------------------------------------------------------- Benchmarks
}
