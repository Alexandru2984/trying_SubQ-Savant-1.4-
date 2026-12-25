//! Comparison workspace: behavioral profile revisions and configuration
//! snapshot differences.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use crate::app::HardwareScopeApp;
use crate::app::comparison::ComparisonView;
use crate::app::query::QueryState;
use crate::ui::charts::{ChartSeries, interactive_chart, unit_from_symbol};
use crate::ui::components::*;
use crate::ui::theme::Theme;

impl HardwareScopeApp {
    pub(crate) fn page_comparison(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut header = div().flex().items_center().gap_2().child(page_header(
            theme,
            self.tr("nav.comparison"),
            self.tr("comparison.subtitle"),
        ));
        if self.comparison.query.is_stale() {
            header = header.child(tagged_chip(
                theme,
                self.tr("comparison.stale"),
                "comparison-stale",
                true,
                cx.listener(|_, _, _, _| {}),
            ));
        }
        let mut content = div().flex().flex_col().gap_4().child(header);

        match &self.comparison.query.state {
            QueryState::Idle => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(card_header(theme, self.tr("comparison.status"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(self.tr("comparison.not_loaded")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("comparison.refresh"),
                            "comparison-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.comparison.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            QueryState::Loading => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.text_muted)
                                .child(self.tr("comparison.loading")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("comparison.cancel"),
                            "comparison-cancel",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.comparison.query.cancel();
                                cx.notify();
                            }),
                        )),
                );
            }
            QueryState::Failed(error) => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .border_color(theme.warning)
                        .child(card_header(theme, self.tr("comparison.failed"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(error.clone())),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("comparison.refresh"),
                            "comparison-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.comparison.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            QueryState::Empty => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(empty_state(theme, self.tr("comparison.empty")))
                        .child(tagged_chip(
                            theme,
                            self.tr("comparison.refresh"),
                            "comparison-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.comparison.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            QueryState::Ready => {
                content = content.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(tagged_chip(
                            theme,
                            format!(
                                "{}: {}",
                                self.tr("comparison.view"),
                                self.comparison.view.slug()
                            ),
                            "comparison-view",
                            true,
                            cx.listener(|app, _, _, cx| {
                                app.comparison.view = app.comparison.view.next();
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            self.tr("comparison.incompatible_only"),
                            "comparison-incompatible-only",
                            self.comparison.filter.incompatible_only,
                            cx.listener(|app, _, _, cx| {
                                app.comparison.filter.incompatible_only =
                                    !app.comparison.filter.incompatible_only;
                                cx.notify();
                            }),
                        ))
                        .child(div().text_size(px(9.5)).text_color(theme.text_faint).child(
                            SharedString::from(format!(
                                "{} {} · {} {}",
                                self.tr("comparison.compatible"),
                                self.comparison.compatible_count(),
                                self.tr("comparison.incompatible"),
                                self.comparison.incompatible_count()
                            )),
                        )),
                );

                match self.comparison.view {
                    ComparisonView::Profiles => {
                        content = content.child(self.comparison_profiles(theme, cx));
                    }
                    ComparisonView::Configuration => {
                        content = content.child(self.comparison_configuration(theme));
                    }
                    ComparisonView::Benchmarks => {
                        content = content.child(self.comparison_benchmarks(theme));
                    }
                    ComparisonView::Findings => {
                        content = content.child(self.comparison_findings(theme));
                    }
                }
            }
        }
        content
    }

    fn comparison_profiles(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.comparison.visible_matching(&self.view.search.text);
        let mut list = div().flex().flex_col().gap_1();
        if visible.is_empty() {
            list = list.child(empty_state(theme, self.tr("comparison.no_matches")));
        }
        for (index, entry) in visible.iter().enumerate() {
            let selected = self.comparison.selected.as_ref() == Some(&entry.key);
            let key = entry.key.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("comparison-entry-{index}")))
                    .debug_selector(move || format!("comparison-entry-{index}"))
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(entry.key.label()))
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
                        app.comparison.select(&key);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .text_ellipsis()
                            .child(SharedString::from(entry.key.label())),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(if entry.comparison.compatible {
                                theme.text_faint
                            } else {
                                theme.warning
                            })
                            .child(SharedString::from(format!(
                                "{} · {} {} ({}) · mad {}",
                                if entry.comparison.compatible {
                                    self.tr("comparison.compatible")
                                } else {
                                    self.tr("comparison.incompatible")
                                },
                                self.tr("word.delta"),
                                entry
                                    .comparison
                                    .median_delta
                                    .map(|value| format!("{value:+.4}"))
                                    .unwrap_or_else(|| "-".to_string()),
                                entry
                                    .comparison
                                    .relative_median_change
                                    .map(|value| format!("{value:+.2}%"))
                                    .unwrap_or_else(|| "-".to_string()),
                                entry
                                    .comparison
                                    .mad_ratio
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".to_string())
                            ))),
                    ),
            );
        }

        let details = match self.comparison.selected_entry() {
            Some(entry) => {
                let comparison = &entry.comparison;
                let mut rows = vec![
                    (
                        self.tr("comparison.baseline").to_string(),
                        format!(
                            "r{} · {} {} · MAD {} · {} {:.1}% · {}",
                            entry.baseline.revision,
                            self.tr("word.median"),
                            entry
                                .baseline
                                .summary
                                .median
                                .map(|value| format!("{value:.4}"))
                                .unwrap_or_else(|| "-".to_string()),
                            entry
                                .baseline
                                .summary
                                .mad
                                .map(|value| format!("{value:.4}"))
                                .unwrap_or_else(|| "-".to_string()),
                            self.tr("word.coverage"),
                            entry.baseline.summary.coverage_percent,
                            entry.baseline.lifecycle.slug()
                        ),
                    ),
                    (
                        self.tr("comparison.candidate").to_string(),
                        format!(
                            "r{} · {} {} · MAD {} · {} {:.1}% · {}",
                            entry.candidate.revision,
                            self.tr("word.median"),
                            entry
                                .candidate
                                .summary
                                .median
                                .map(|value| format!("{value:.4}"))
                                .unwrap_or_else(|| "-".to_string()),
                            entry
                                .candidate
                                .summary
                                .mad
                                .map(|value| format!("{value:.4}"))
                                .unwrap_or_else(|| "-".to_string()),
                            self.tr("word.coverage"),
                            entry.candidate.summary.coverage_percent,
                            entry.candidate.lifecycle.slug()
                        ),
                    ),
                    (
                        self.tr("comparison.median_delta").to_string(),
                        comparison
                            .median_delta
                            .map(|value| format!("{value:+.6}"))
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                    (
                        self.tr("comparison.relative").to_string(),
                        comparison
                            .relative_median_change
                            .map(|value| format!("{value:+.3}%"))
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                    (
                        self.tr("comparison.mad_ratio").to_string(),
                        comparison
                            .mad_ratio
                            .map(|value| format!("{value:.4}"))
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                    (
                        self.tr("comparison.coverage_delta").to_string(),
                        comparison
                            .coverage_delta
                            .map(|value| format!("{value:+.2} pp"))
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                    (
                        self.tr("comparison.incompatibilities").to_string(),
                        if comparison.incompatibilities.is_empty() {
                            "-".to_string()
                        } else {
                            comparison
                                .incompatibilities
                                .iter()
                                .map(|incompatibility| incompatibility.slug())
                                .collect::<Vec<_>>()
                                .join(", ")
                        },
                    ),
                ];
                rows.retain(|(_, value)| value != "-");
                let mut grid = div().flex().flex_col().gap_1();
                for (key, value) in rows {
                    grid = grid.child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(px(10.0))
                            .child(
                                div()
                                    .w(px(150.0))
                                    .text_color(theme.text_faint)
                                    .child(SharedString::from(key)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text_muted)
                                    .child(SharedString::from(value)),
                            ),
                    );
                }
                // Baseline vs candidate medians, bounded to two points.
                if let (Some(baseline), Some(candidate)) = (
                    entry.baseline.summary.median,
                    entry.candidate.summary.median,
                ) {
                    let baseline_at = entry
                        .baseline
                        .created_at_ms
                        .min(entry.candidate.created_at_ms.saturating_sub(1));
                    let points = vec![
                        hardwarescope::history::SeriesPoint {
                            at_ms: baseline_at,
                            value: Some(baseline),
                        },
                        hardwarescope::history::SeriesPoint {
                            at_ms: entry.candidate.created_at_ms.max(baseline_at + 1),
                            value: Some(candidate),
                        },
                    ];
                    let entity = cx.entity();
                    let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
                        entity.update(cx, |app, cx| {
                            app.handle_chart_event("comparison-detail", event);
                            cx.notify();
                        });
                    };
                    grid = grid.child(interactive_chart(
                        theme,
                        "comparison-detail-chart",
                        vec![ChartSeries::new(
                            entry.key.metric_id.clone(),
                            points,
                            theme.accent,
                            unit_from_symbol(&entry.key.unit),
                        )],
                        120.0,
                        self.view.chart_state("comparison-detail"),
                        on_event,
                    ));
                }
                grid
            }
            None => div().child(empty_state(theme, self.tr("comparison.no_selection"))),
        };

        div()
            .flex()
            .gap_4()
            .items_start()
            .child(
                panel(theme)
                    .p_3()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(card_header(
                        theme,
                        self.tr("comparison.profiles"),
                        Some(format!("{}", visible.len())),
                    ))
                    .child(list),
            )
            .child(
                panel(theme)
                    .p_3()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(card_header(theme, self.tr("comparison.details"), None))
                    .child(details),
            )
    }

    fn comparison_configuration(&self, theme: &Theme) -> impl IntoElement {
        let Some(configuration) = &self.comparison.data.configuration else {
            return empty_state(theme, self.tr("comparison.no_configuration")).into_any_element();
        };
        let mut body = div().flex().flex_col().gap_2().child(
            div()
                .text_size(px(10.0))
                .font_family(theme.mono_font.clone())
                .text_color(theme.text_faint)
                .child(SharedString::from(format!(
                    "{} .. {}",
                    hardwarescope::model::format_unix_ms_utc(configuration.from.observed_at_ms),
                    hardwarescope::model::format_unix_ms_utc(configuration.to.observed_at_ms)
                ))),
        );
        if configuration.diff.changes.is_empty() {
            body = body.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(self.tr("comparison.no_changes")),
            );
        }
        for change in &configuration.diff.changes {
            let before = change
                .before
                .as_ref()
                .map(|attribute| {
                    attribute
                        .value
                        .clone()
                        .unwrap_or_else(|| attribute.availability.as_str().to_string())
                })
                .unwrap_or_else(|| "-".to_string());
            let after = change
                .after
                .as_ref()
                .map(|attribute| {
                    attribute
                        .value
                        .clone()
                        .unwrap_or_else(|| attribute.availability.as_str().to_string())
                })
                .unwrap_or_else(|| "-".to_string());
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
                            "{} · {} · {}",
                            change.component_id,
                            change.category.slug(),
                            change.attribute.as_deref().unwrap_or("-")
                        )),
                    ))
                    .child(
                        div()
                            .text_size(px(9.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_muted)
                            .child(SharedString::from(format!(
                                "{}: {} → {} · {}",
                                self.tr("comparison.certainty"),
                                before,
                                after,
                                match change.certainty {
                                    hardwarescope::configuration::ChangeCertainty::Observed =>
                                        "observed",
                                    hardwarescope::configuration::ChangeCertainty::Uncertain =>
                                        "uncertain",
                                }
                            ))),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_faint)
                            .child(SharedString::from(change.explanation.clone())),
                    ),
            );
        }
        body.into_any_element()
    }

    fn comparison_benchmarks(&self, theme: &Theme) -> impl IntoElement {
        let visible: Vec<_> = self
            .comparison
            .data
            .benchmarks
            .iter()
            .filter(|entry| self.comparison.filter.matches_benchmark(entry))
            .collect();
        let mut rows = div().flex().flex_col().gap_1();
        if visible.is_empty() {
            rows = rows.child(empty_state(theme, self.tr("comparison.no_benchmarks")));
        }
        for entry in visible {
            let (text, color) = match &entry.comparison {
                Ok(comparison) => (
                    format!(
                        "{} · {:.3} → {:.3} · {:+.2}%",
                        entry.workload,
                        comparison.baseline,
                        comparison.candidate,
                        comparison.percent
                    ),
                    theme.text_muted,
                ),
                Err(incompatibility) => (
                    format!(
                        "{} · {}: {}",
                        entry.workload,
                        self.tr("comparison.not_comparable"),
                        incompatibility.slug()
                    ),
                    theme.warning,
                ),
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
                            .w(px(170.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{} .. {}",
                                hardwarescope::model::format_unix_ms_utc(entry.baseline_at_ms),
                                hardwarescope::model::format_unix_ms_utc(entry.candidate_at_ms)
                            ))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(color)
                            .child(SharedString::from(text)),
                    ),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(card_header(
                theme,
                self.tr("comparison.benchmarks"),
                Some(format!("{}", self.comparison.data.benchmarks.len())),
            ))
            .child(rows)
    }

    fn comparison_findings(&self, theme: &Theme) -> impl IntoElement {
        let mut rows = div().flex().flex_col().gap_2();
        if self.comparison.data.findings.is_empty() {
            rows = rows.child(empty_state(theme, self.tr("comparison.no_findings")));
        }
        for finding in &self.comparison.data.findings {
            rows = rows.child(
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
                            "{} · {} · {} · {} {}",
                            finding.rule_id,
                            finding.component,
                            finding.category.slug(),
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
                                "{} {} · {} {} · {} {} · {} {}",
                                finding.supporting.len(),
                                self.tr("word.supporting"),
                                finding.contradicting.len(),
                                self.tr("word.contradicting"),
                                finding.missing.len(),
                                self.tr("word.missing"),
                                finding.candidate.alternatives.len(),
                                self.tr("word.alternatives")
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
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(card_header(
                theme,
                self.tr("comparison.findings"),
                Some(format!("{}", self.comparison.data.findings.len())),
            ))
            .child(rows)
    }
}
