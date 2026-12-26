//! Investigation workspace: incident list, evidence timeline, diagnoses and
//! deterministic replay controls.

use hardwarescope::assistant::AssistantQuestion;
use hardwarescope::incident::{EvidenceClass, Incident, IncidentSeverity, ResolutionStatus};

use super::*;
use crate::app::query::QueryState;

impl HardwareScopeApp {
    fn investigation_status_text(&self, status: ResolutionStatus) -> &'static str {
        match status {
            ResolutionStatus::Open => self.tr("investigation.open"),
            ResolutionStatus::Acknowledged => self.tr("investigation.acknowledged"),
            ResolutionStatus::Resolved => self.tr("investigation.resolved"),
            ResolutionStatus::Unknown => self.tr("common.unavailable"),
        }
    }

    fn investigation_filter_text(&self) -> &'static str {
        match self.investigation.status_filter {
            None => self.tr("investigation.all"),
            Some(ResolutionStatus::Open) => self.tr("investigation.open"),
            Some(ResolutionStatus::Acknowledged) => self.tr("investigation.acknowledged"),
            Some(ResolutionStatus::Resolved) => self.tr("investigation.resolved"),
            Some(ResolutionStatus::Unknown) => self.tr("common.unavailable"),
        }
    }

    fn incident_list(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.investigation.status_filter;
        let selected = self.investigation.selected_incident.clone();
        let incidents: Vec<&Incident> = self
            .incident_store
            .incidents()
            .iter()
            .rev()
            .filter(|incident| filter.is_none_or(|status| incident.status == status))
            .take(50)
            .collect();
        let mut list = div().flex().flex_col().gap_2();
        if incidents.is_empty() {
            list = list.child(empty_state(theme, self.tr("investigation.empty")));
        }
        for incident in incidents {
            let id = incident.id.clone();
            let id_for_select = id.clone();
            let id_for_key = id.clone();
            let element_id = format!("inv-incident-{id}");
            let is_selected = selected.as_deref() == Some(id.as_str());
            let accessible_label = format!(
                "{} {}",
                self.tr("investigation.timeline"),
                self.tr_dynamic(&incident.title_key)
            );
            let color = match incident.severity {
                IncidentSeverity::Critical => theme.danger,
                IncidentSeverity::Warning => theme.warning,
                IncidentSeverity::Info => theme.accent,
            };
            list = list.child(
                panel(theme)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .cursor_pointer()
                    .id(SharedString::from(element_id.clone()))
                    .focusable()
                    .tab_stop(true)
                    .role(gpui::Role::Button)
                    .aria_label(accessible_label)
                    .when(is_selected, |this| {
                        this.border_color(theme.accent)
                            .track_focus(&self.investigation.incident_focus)
                    })
                    .debug_selector(move || element_id)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.select_incident(&id_for_select);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |app, event: &gpui::KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            app.select_incident(&id_for_key);
                            app.investigate_selected_incident();
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge(theme, self.tr(incident.severity.label_key()), color))
                            .child(badge(
                                theme,
                                self.investigation_status_text(incident.status),
                                theme.text_muted,
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(9.0))
                                    .text_color(theme.text_faint)
                                    .child(format!(
                                        "{} {}",
                                        incident.events.len(),
                                        self.tr("word.events")
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(self.tr_dynamic(incident.title_key.as_str())),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .text_ellipsis()
                            .child(if incident.summary.is_empty() {
                                incident.components.join(", ")
                            } else {
                                self.tr_summary(&incident.summary)
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_faint)
                            .child(hardwarescope::model::format_unix_ms_utc(
                                incident.started_at_ms,
                            ))
                            .child(incident.components.join(" · ")),
                    ),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .w(px(360.0))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title(theme, self.tr("investigation.timeline")))
                    .child(tagged_chip(
                        theme,
                        self.investigation_filter_text(),
                        "inv-filter",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.cycle_incident_filter();
                            cx.notify();
                        }),
                    )),
            )
            .child(list)
    }

    fn assistant_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut chips = div().flex().flex_wrap().gap_2();
        for question in AssistantQuestion::ALL {
            chips = chips.child(tagged_chip(
                theme,
                self.tr(question.label_key()),
                format!("inv-ai-{}", question.label_key()),
                self.investigation.assistant_question == question,
                cx.listener(move |app, _, _, cx| {
                    app.ask_investigation_assistant(question);
                    cx.notify();
                }),
            ));
        }
        let answer = self.investigation.assistant_answer.as_ref().map(|answer| {
            let statements = answer
                .observations
                .iter()
                .chain(answer.explanations.iter())
                .map(|statement| {
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.text_muted)
                        .child(format!(
                            "{} [{}]",
                            statement.text,
                            statement.evidence.join(", ")
                        ))
                })
                .collect::<Vec<_>>();
            let list = |title: &'static str, values: &[String]| {
                (!values.is_empty()).then(|| {
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.text_faint)
                        .child(format!("{title}: {}", values.join("; ")))
                })
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text)
                        .child(answer.summary.clone()),
                )
                .children(statements)
                .when_some(
                    list(
                        self.tr("investigation.missing_measurements"),
                        &answer.missing,
                    ),
                    |this, row| this.child(row),
                )
                .when_some(
                    list(self.tr("evidence.temporal"), &answer.uncertainty),
                    |this, row| this.child(row),
                )
                .when_some(
                    list(self.tr("investigation.verification"), &answer.verification),
                    |this, row| this.child(row),
                )
        });
        let command_name = self
            .settings
            .local_inference_command
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| self.tr("assistant.not_configured").to_string());
        let local_output: Option<AnyElement> = match &self.investigation.local_result {
            Some(Ok(draft)) => {
                let mut list = div().flex().flex_col().gap_1();
                for statement in draft.statements.iter().take(8) {
                    list = list.child(div().text_size(px(9.5)).text_color(theme.text_muted).child(
                        format!("{} [{}]", statement.text, statement.evidence.join(", ")),
                    ));
                }
                Some(list.into_any_element())
            }
            Some(Err(error)) => Some(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.warning)
                    .child(error.clone())
                    .into_any_element(),
            ),
            None => None,
        };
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
                    .child(section_title(theme, self.tr("assistant.title")))
                    .child(badge(theme, self.tr("assistant.backend"), theme.text_muted)),
            )
            .child(chips)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(badge(theme, command_name, theme.text_muted))
                    .child(tagged_chip(
                        theme,
                        self.tr("assistant.configure"),
                        "assistant-configure-local",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.prompt_local_inference_command(cx);
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("assistant.run"),
                        "assistant-run-local",
                        self.investigation.local_running,
                        cx.listener(|app, _, _, cx| {
                            app.run_local_inference();
                            cx.notify();
                        }),
                    ))
                    .when(self.investigation.local_running, |this| {
                        this.child(badge(theme, self.tr("assistant.running"), theme.accent))
                    }),
            )
            .child(
                div()
                    .text_size(px(9.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("assistant.runtime_unavailable")),
            )
            .when_some(answer, |this, answer| this.child(answer))
            .when_some(local_output, |this, output| this.child(output))
    }

    fn benchmark_window_panel(
        &self,
        theme: &Theme,
        window: &crate::app::BenchmarkWindowView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let phases = [
            (
                "before",
                window.comparison.before.as_ref(),
                theme.text_muted,
            ),
            ("during", window.comparison.during.as_ref(), theme.accent),
            ("after", window.comparison.after.as_ref(), theme.text_muted),
        ];
        let mut statistics = div().flex().flex_col().gap_1();
        statistics = statistics.child(
            div()
                .flex()
                .gap_3()
                .text_size(px(8.5))
                .text_color(theme.text_faint)
                .child(div().w(px(70.0)).child("window"))
                .child(div().w(px(65.0)).child("samples"))
                .child(div().w(px(65.0)).child("valid"))
                .child(div().w(px(65.0)).child("missing"))
                .child(div().w(px(90.0)).child("min"))
                .child(div().w(px(90.0)).child("mean"))
                .child(div().w(px(90.0)).child("max"))
                .child(div().w(px(90.0)).child("p95")),
        );
        for (label, summary, _) in &phases {
            let Some(summary) = summary else {
                continue;
            };
            let value = |value: Option<f64>| {
                value
                    .map(|value| format!("{value:.3}"))
                    .unwrap_or_else(|| self.tr("value.unavailable").to_string())
            };
            statistics = statistics.child(
                div()
                    .flex()
                    .gap_3()
                    .text_size(px(8.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_muted)
                    .child(div().w(px(70.0)).child((*label).to_string()))
                    .child(
                        div()
                            .w(px(65.0))
                            .child(summary.statistics.samples.to_string()),
                    )
                    .child(
                        div()
                            .w(px(65.0))
                            .child(summary.statistics.valid.to_string()),
                    )
                    .child(
                        div()
                            .w(px(65.0))
                            .child(summary.statistics.missing.to_string()),
                    )
                    .child(div().w(px(90.0)).child(value(summary.statistics.min)))
                    .child(div().w(px(90.0)).child(value(summary.statistics.mean)))
                    .child(div().w(px(90.0)).child(value(summary.statistics.max)))
                    .child(div().w(px(90.0)).child(value(summary.statistics.p95))),
            );
        }

        let mut charts = div().flex().flex_col().gap_2();
        for (index, (phase, summary, color)) in phases.into_iter().enumerate() {
            let Some(summary) = summary else {
                continue;
            };
            let selection =
                hardwarescope::analytics::TimeSelection::new(summary.start_ms, summary.end_ms);
            let points: Vec<SeriesPoint> = window
                .series
                .iter()
                .filter(|point| selection.contains(point.at_ms))
                .copied()
                .collect();
            let key = format!("benchmark-window#{phase}");
            let state = self.view.chart_state(&key);
            let entity = cx.entity();
            let handler_key = key.clone();
            let on_event = move |event, _window: &mut Window, cx: &mut App| {
                entity.update(cx, |app, cx| {
                    app.handle_chart_event(&handler_key, event);
                    cx.notify();
                });
            };
            let selector = match index {
                0 => "benchmark-window-before",
                1 => "benchmark-window-during",
                _ => "benchmark-window-after",
            };
            charts =
                charts.child(
                    panel(theme)
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(9.0)).text_color(theme.text_faint).child(
                            format!("{phase} · {} .. {}", summary.start_ms, summary.end_ms),
                        ))
                        .child(interactive_chart(
                            theme,
                            selector,
                            vec![ChartSeries::new(
                                phase.to_string(),
                                points,
                                color,
                                metric_unit(&window.metric),
                            )],
                            90.0,
                            state,
                            on_event,
                        )),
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
                    .child(section_title(
                        theme,
                        self.tr("investigation.benchmark_windows").to_string(),
                    ))
                    .child(badge(theme, window.label.clone(), theme.accent))
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(9.0))
                            .text_color(theme.text_muted)
                            .child(window.metric.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(8.5))
                            .text_color(theme.text_faint)
                            .child(format!(
                                "{} {} .. {}",
                                self.tr("word.during"),
                                window.during.start_ms,
                                window.during.end_ms
                            )),
                    ),
            )
            .child(statistics)
            .child(charts)
            .into_any_element()
    }

    fn incident_chart(
        &self,
        theme: &Theme,
        incident: &Incident,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const SELECTORS: [&str; 4] = [
            "investigation-chart-0",
            "investigation-chart-1",
            "investigation-chart-2",
            "investigation-chart-3",
        ];
        let metrics: std::collections::BTreeSet<String> = incident
            .events
            .iter()
            .flat_map(|event| {
                event
                    .evidence
                    .iter()
                    .filter_map(|evidence| evidence.metric.clone())
            })
            .collect();
        let colors = [
            theme.accent,
            theme.warning,
            theme.chart_disk,
            theme.chart_gpu,
        ];
        let mut column = div().flex().flex_col().gap_2();
        let mut rendered = 0_usize;
        for (index, metric) in metrics.iter().take(SELECTORS.len()).enumerate() {
            let points = self.series(metric);
            if points.is_empty() {
                continue;
            }
            // Every `investigation-detail#...` chart shares the pointer cursor
            // through ViewState while retaining its own zoom and freeze state.
            let key = format!("investigation-detail#{metric}");
            let state = self.view.chart_state(&key);
            let entity = cx.entity();
            let handler_key = key.clone();
            let on_event = move |event, _window: &mut Window, cx: &mut App| {
                entity.update(cx, |app, cx| {
                    app.handle_chart_event(&handler_key, event);
                    cx.notify();
                });
            };
            let chart = interactive_chart(
                theme,
                SELECTORS[index],
                vec![ChartSeries::new(
                    metric.clone(),
                    points,
                    colors[index],
                    metric_unit(metric),
                )],
                120.0,
                state,
                on_event,
            );
            column = column.child(
                panel(theme)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_title(theme, metric.clone()))
                            .child(
                                div()
                                    .text_size(px(9.0))
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text_faint)
                                    .child(metric_unit(metric).symbol().to_string()),
                            ),
                    )
                    .child(chart),
            );
            rendered += 1;
        }
        if rendered == 0 {
            return panel(theme)
                .p_3()
                .child(empty_state(theme, self.tr("history.no_metrics")))
                .into_any_element();
        }
        column.into_any_element()
    }

    fn incident_detail(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(id) = self.investigation.selected_incident.clone() else {
            return panel(theme)
                .p_4()
                .flex_1()
                .child(empty_state(theme, self.tr("investigation.select")))
                .into_any_element();
        };
        let Some(incident) = self.incident_store.get(&id) else {
            return panel(theme)
                .p_4()
                .flex_1()
                .child(empty_state(theme, self.tr("investigation.select")))
                .into_any_element();
        };
        let color = match incident.severity {
            IncidentSeverity::Critical => theme.danger,
            IncidentSeverity::Warning => theme.warning,
            IncidentSeverity::Info => theme.accent,
        };
        let mut diagnoses = div().flex().flex_col().gap_2();
        if incident.diagnoses.is_empty() {
            diagnoses = diagnoses.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("investigation.no_evidence")),
            );
        }
        for diagnosis in &incident.diagnoses {
            let classification = match diagnosis.classification {
                EvidenceClass::MeasuredObservation => self.tr("evidence.measured"),
                EvidenceClass::HardwareReportedState => self.tr("evidence.hardware_reported"),
                EvidenceClass::StatisticalAnomaly => self.tr("evidence.statistical"),
                EvidenceClass::TemporalCorrelation => self.tr("evidence.temporal"),
                EvidenceClass::PlausibleHypothesis => self.tr("evidence.hypothesis"),
                EvidenceClass::ConfirmedCondition => self.tr("evidence.confirmed"),
                EvidenceClass::InsufficientEvidence => self.tr("evidence.insufficient"),
            };
            diagnoses =
                diagnoses.child(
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
                                .child(badge(theme, classification, theme.accent))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text)
                                        .child(self.tr_dynamic(diagnosis.title_key.as_str())),
                                ),
                        )
                        .child(div().text_size(px(9.5)).text_color(theme.text_muted).child(
                            format!(
                                "{}: {}",
                                self.tr("investigation.evidence"),
                                diagnosis.supporting_evidence.join(", ")
                            ),
                        ))
                        .when(!diagnosis.missing_measurements.is_empty(), |this| {
                            this.child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                                format!(
                                    "{}: {}",
                                    self.tr("investigation.missing_measurements"),
                                    diagnosis.missing_measurements.join("; ")
                                ),
                            ))
                        })
                        .when(!diagnosis.alternative_explanations.is_empty(), |this| {
                            this.child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                                format!(
                                    "{}: {}",
                                    self.tr("investigation.alternatives"),
                                    diagnosis.alternative_explanations.join("; ")
                                ),
                            ))
                        })
                        .when(!diagnosis.verification_steps.is_empty(), |this| {
                            this.child(div().text_size(px(9.5)).text_color(theme.text_muted).child(
                                format!(
                                    "{}: {}",
                                    self.tr("investigation.verification"),
                                    diagnosis.verification_steps.join("; ")
                                ),
                            ))
                        }),
                );
        }

        let mut events = div().flex().flex_col();
        for event in incident.events.iter().rev().take(80) {
            let event_color = match event.severity {
                IncidentSeverity::Critical => theme.danger,
                IncidentSeverity::Warning => theme.warning,
                IncidentSeverity::Info => theme.accent,
            };
            let evidence = event
                .evidence
                .iter()
                .take(5)
                .map(|evidence| evidence.text.clone())
                .collect::<Vec<_>>()
                .join(" · ");
            events = events.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge(
                                theme,
                                self.tr(event.severity.label_key()),
                                event_color,
                            ))
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child(event.category.slug().replace('_', " ")),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_size(px(9.0))
                                    .text_color(theme.text_faint)
                                    .child(hardwarescope::model::format_unix_ms_utc(event.at_ms)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text)
                            .child(self.tr_dynamic(event.title_key.as_str())),
                    )
                    .when(!event.summary.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_muted)
                                .child(self.tr_summary(&event.summary)),
                        )
                    })
                    .when(!evidence.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(9.0))
                                .text_color(theme.text_faint)
                                .child(evidence),
                        )
                    }),
            );
        }

        let replay = self.investigation.replay.as_ref().map(|replay| {
            let current = replay
                .current()
                .map(|frame| {
                    format!(
                        "{} · {:.0}% · {} {}",
                        hardwarescope::model::format_unix_ms_utc(frame.at_ms),
                        replay.progress() * 100.0,
                        frame.values.len(),
                        self.tr("word.values")
                    )
                })
                .unwrap_or_default();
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
                        .child(section_title(theme, self.tr("investigation.replay")))
                        .child(badge(
                            theme,
                            if replay.source().is_synthetic() {
                                self.tr("investigation.replay.synthetic")
                            } else {
                                self.tr("investigation.replay.recording")
                            },
                            theme.text_muted,
                        ))
                        .child(div().flex_1())
                        .child(tagged_chip(
                            theme,
                            if replay.paused() {
                                self.tr("investigation.replay.resume")
                            } else {
                                self.tr("investigation.replay.pause")
                            },
                            "inv-replay-toggle",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.toggle_replay();
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            self.tr("investigation.replay.step"),
                            "inv-replay-step",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.step_replay();
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            "1x",
                            "inv-speed-1",
                            replay.speed() == 1.0,
                            cx.listener(|app, _, _, cx| {
                                app.set_replay_speed(1.0);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            "2x",
                            "inv-speed-2",
                            replay.speed() == 2.0,
                            cx.listener(|app, _, _, cx| {
                                app.set_replay_speed(2.0);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            "4x",
                            "inv-speed-4",
                            replay.speed() == 4.0,
                            cx.listener(|app, _, _, cx| {
                                app.set_replay_speed(4.0);
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .font_family(theme.mono_font.clone())
                        .text_size(px(9.5))
                        .text_color(theme.text_muted)
                        .child(current),
                )
                .child(
                    div()
                        .h(px(4.0))
                        .w_full()
                        .rounded_full()
                        .bg(theme.border)
                        .child(
                            div()
                                .h(px(4.0))
                                .rounded_full()
                                .bg(theme.accent)
                                .w(gpui::relative(replay.progress())),
                        ),
                )
        });

        panel(theme)
            .p_4()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(badge(theme, self.tr(incident.severity.label_key()), color))
                    .child(badge(
                        theme,
                        self.investigation_status_text(incident.status),
                        theme.text_muted,
                    ))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(self.tr_dynamic(incident.title_key.as_str())),
                    )
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.acknowledge"),
                        "inv-ack",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.acknowledge_selected_incident();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.resolve"),
                        "inv-resolve",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.resolve_selected_incident();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.investigate"),
                        "inv-investigate",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.investigate_selected_incident();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.replay"),
                        "inv-replay",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.start_incident_replay();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.export"),
                        "inv-export",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.export_incident_bundle();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.import"),
                        "inv-import",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.prompt_evidence_import(cx);
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.reset_baselines"),
                        "inv-reset-baselines",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.reset_anomaly_baselines();
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(self.tr_summary(&incident.summary)),
            )
            .when_some(replay, |this, replay| this.child(replay))
            .child(self.incident_chart(theme, incident, cx))
            .child(self.assistant_panel(theme, cx))
            .child(section_title(theme, self.tr("investigation.diagnoses")))
            .child(diagnoses)
            .child(section_title(theme, self.tr("investigation.timeline")))
            .child(events)
            .child(self.hypotheses_panel(theme, cx))
            .child(self.incident_context_panel(theme))
            .child(self.firmware_context_panel(theme))
            .into_any_element()
    }

    /// Analyst-authored hypotheses with cross-domain evidence links.
    fn hypotheses_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = div().flex().flex_col().gap_2();
        for hypothesis in self.investigation.hypotheses.iter().take(20) {
            let counts = hypothesis.counts();
            let mut links = div().flex().flex_col().gap_0p5();
            for relationship in [
                hardwarescope::hypothesis::Relationship::Supporting,
                hardwarescope::hypothesis::Relationship::Contradicting,
                hardwarescope::hypothesis::Relationship::Contextual,
            ] {
                for link in hypothesis
                    .links
                    .iter()
                    .filter(|link| link.relationship == relationship)
                {
                    links = links.child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_muted)
                            .child(SharedString::from(format!(
                                "{} · {} · {} · {}",
                                relationship.as_str(),
                                link.kind.as_str(),
                                link.reference,
                                link.label
                            ))),
                    );
                }
            }
            rows = rows.child(
                div()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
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
                                hypothesis.status.as_str(),
                                match hypothesis.status {
                                    hardwarescope::hypothesis::HypothesisStatus::Confirmed => {
                                        theme.success
                                    }
                                    hardwarescope::hypothesis::HypothesisStatus::Refuted => {
                                        theme.danger
                                    }
                                    hardwarescope::hypothesis::HypothesisStatus::Supported => {
                                        theme.accent
                                    }
                                    hardwarescope::hypothesis::HypothesisStatus::Contradicted => {
                                        theme.warning
                                    }
                                    _ => theme.text_muted,
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text)
                                    .child(SharedString::from(hypothesis.title.clone())),
                            )
                            .child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                                SharedString::from(format!(
                                    "support={} contradict={} context={} · {} {}",
                                    counts.supporting,
                                    counts.contradicting,
                                    counts.contextual,
                                    self.tr("word.derived"),
                                    hypothesis.derived_status().as_str()
                                )),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(hypothesis.statement.clone())),
                    )
                    .child(links),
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
                    .child(section_title(theme, self.tr("investigation.hypotheses")))
                    .child(div().flex_1())
                    .child(tagged_chip(
                        theme,
                        self.tr("investigation.hypothesis_from_context"),
                        "hypothesis-from-context",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.create_hypothesis_from_firmware_context();
                            cx.notify();
                        }),
                    )),
            )
            .when_some(
                self.investigation.hypothesis_message.clone(),
                |this, message| {
                    this.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(message)),
                    )
                },
            )
            .when(self.investigation.hypotheses.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.text_faint)
                        .child(self.tr("investigation.hypothesis_none")),
                )
            })
            .child(rows)
    }

    /// Firmware observations and imported metadata associated with the
    /// selected incident, kept distinct by source and observation domain.
    /// Recorded power and temperature before the incident and from its start on.
    fn incident_context_panel(&self, theme: &Theme) -> impl IntoElement {
        let unavailable = || self.tr("investigation.context_no_value").to_string();
        let rows: Vec<_> = self
            .investigation
            .context_rows
            .iter()
            .take(12)
            .map(|row| {
                let mean = |stats: Option<hardwarescope::incident_context::WindowStats>| {
                    stats.map_or_else(unavailable, |stats| row.unit.format(stats.mean))
                };
                let peak = row
                    .after
                    .map_or_else(unavailable, |stats| row.unit.format(stats.peak));
                div()
                    .text_size(px(10.0))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!(
                        "{} · {} → {} · {} {} · n={}/{}",
                        row.label(),
                        mean(row.before),
                        mean(row.after),
                        self.tr("investigation.context_peak"),
                        peak,
                        row.before.map_or(0, |stats| stats.samples),
                        row.after.map_or(0, |stats| stats.samples),
                    )))
            })
            .collect();
        let state = match &self.investigation.context.state {
            QueryState::Loading => Some(self.tr("common.loading").to_string()),
            QueryState::Failed(error) => Some(error.clone()),
            QueryState::Idle | QueryState::Empty => {
                Some(self.tr("investigation.context_none").to_string())
            }
            QueryState::Ready => None,
        };
        panel(theme)
            .debug_selector(|| "incident-context".into())
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("investigation.context")))
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("investigation.context_hint")),
            )
            .when_some(state, |this, state| {
                this.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.text_faint)
                        .child(state),
                )
            })
            .children(rows)
    }

    fn firmware_context_panel(&self, theme: &Theme) -> impl IntoElement {
        let observations: Vec<_> = self
            .investigation
            .firmware_context
            .iter()
            .take(20)
            .map(|observation| {
                div()
                    .text_size(px(10.0))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!(
                        "{} · {} · {} · fw {} · rev {}",
                        hardwarescope::model::format_unix_ms_utc(observation.collected_at_ms),
                        observation.platform_identity,
                        observation.source.as_str(),
                        observation.firmware_version.as_deref().unwrap_or("-"),
                        observation.firmware_revision.as_deref().unwrap_or("-")
                    )))
            })
            .collect();
        let imports: Vec<_> = self
            .investigation
            .firmware_imports
            .iter()
            .take(20)
            .map(|document| {
                div()
                    .text_size(px(10.0))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!(
                        "{} · {} · {} · sha256 {}…",
                        hardwarescope::model::format_unix_ms_utc(document.imported_at_ms),
                        document.document_type,
                        document.observation_domain,
                        &document.document_sha256[..12.min(document.document_sha256.len())]
                    )))
            })
            .collect();
        let discrepancies: Vec<_> = self
            .investigation
            .firmware_discrepancies
            .iter()
            .take(20)
            .map(|row| {
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!(
                        "{} · {} · local={:?} imported={:?}",
                        row.field,
                        row.class.as_str(),
                        row.local,
                        row.imported
                    )))
            })
            .collect();
        let empty = observations.is_empty() && imports.is_empty();
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(
                theme,
                self.tr("investigation.firmware_context"),
            ))
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(theme.text_faint)
                    .child(self.tr("investigation.firmware_window")),
            )
            .when_some(
                self.investigation.firmware_message.clone(),
                |this, message| {
                    this.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.warning)
                            .child(SharedString::from(message)),
                    )
                },
            )
            .when(empty, |this| {
                this.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.text_faint)
                        .child(self.tr("investigation.firmware_none")),
                )
            })
            .children(observations)
            .children(imports)
            .children(discrepancies)
    }

    pub(crate) fn page_investigation(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let benchmark_panel = self
            .investigation
            .benchmark_window
            .as_ref()
            .map(|window| self.benchmark_window_panel(theme, window, cx));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(page_header(
                theme,
                self.tr("nav.investigation"),
                self.tr("investigation.subtitle"),
            ))
            .child(div().flex().items_center().gap_2().child(tagged_chip(
                theme,
                format!(
                    "{}: {}",
                    self.tr("settings.anomaly_sensitivity"),
                    self.tr(self.settings.anomaly_sensitivity.label_key())
                ),
                "inv-sensitivity",
                false,
                cx.listener(|app, _, _, cx| {
                    app.cycle_anomaly_sensitivity();
                    cx.notify();
                }),
            )))
            .when_some(benchmark_panel, |this, panel| this.child(panel))
            .when_some(self.investigation.message.clone(), |this, message| {
                this.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.text_muted)
                        .child(message),
                )
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(self.incident_list(theme, cx))
                    .child(self.incident_detail(theme, cx)),
            )
    }
}

fn metric_unit(metric: &str) -> Unit {
    let id = metric.to_ascii_lowercase();
    if id.contains("temp") || id.contains("thermal") {
        Unit::Celsius
    } else if id.contains("fan") {
        Unit::Rpm
    } else if id.contains("freq") {
        Unit::Hertz
    } else if id.contains("power") || id.contains("watt") {
        Unit::Watts
    } else if id.contains("latency") || id.contains("await") {
        Unit::Seconds
    } else if id.contains("network") || id.contains("throughput") || id.contains("bytes_per_sec") {
        Unit::BytesPerSecond
    } else if id.contains("usage")
        || id.contains("util")
        || id.contains("percent")
        || id.contains("pressure")
        || id.contains("battery")
        || id.contains("charge")
    {
        Unit::Percent
    } else if id.contains("memory") || id.contains("bytes") {
        Unit::Bytes
    } else {
        Unit::Count
    }
}
