//! Behavioral Profiles workspace: context-aware baseline revisions, robust
//! statistics, confidence and longitudinal trend inspection.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use crate::app::HardwareScopeApp;
use crate::app::profiles::ProfilesFilter;
use crate::app::query::QueryState;
use crate::ui::charts::{ChartSeries, interactive_chart, unit_from_symbol};
use crate::ui::components::*;
use crate::ui::theme::Theme;

impl HardwareScopeApp {
    pub(crate) fn page_profiles(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut header = div().flex().items_center().gap_2().child(page_header(
            theme,
            self.tr("nav.profiles"),
            self.tr("profiles.subtitle"),
        ));
        if self.profiles.query.is_stale() {
            header = header.child(tagged_chip(
                theme,
                self.tr("profiles.stale"),
                "profiles-stale",
                true,
                cx.listener(|_, _, _, _| {}),
            ));
        }
        let mut content = div().flex().flex_col().gap_4().child(header);

        match &self.profiles.query.state {
            QueryState::Idle => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(card_header(theme, self.tr("profiles.status"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(self.tr("profiles.not_loaded")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("profiles.refresh"),
                            "profiles-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.profiles.refresh();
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
                                .child(self.tr("profiles.loading")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("profiles.cancel"),
                            "profiles-cancel",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.profiles.query.cancel();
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
                        .child(card_header(theme, self.tr("profiles.failed"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(error.clone())),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("profiles.refresh"),
                            "profiles-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.profiles.refresh();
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
                        .child(empty_state(theme, self.tr("profiles.empty")))
                        .child(tagged_chip(
                            theme,
                            self.tr("profiles.refresh"),
                            "profiles-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.profiles.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            QueryState::Ready => {
                let visible = self.profiles.visible_matching(&self.view.search.text);
                let hidden = self
                    .profiles
                    .data
                    .entries
                    .len()
                    .saturating_sub(visible.len());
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
                                self.tr("profiles.lifecycle"),
                                self.profiles
                                    .filter
                                    .lifecycle
                                    .map(|lifecycle| lifecycle.slug())
                                    .unwrap_or(self.tr("value.all"))
                            ),
                            "profiles-filter-lifecycle",
                            self.profiles.filter.lifecycle.is_some(),
                            cx.listener(|app, _, _, cx| {
                                app.profiles.filter.lifecycle =
                                    next_lifecycle(app.profiles.filter.lifecycle);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            format!(
                                "{}: {}",
                                self.tr("profiles.trend"),
                                self.profiles
                                    .filter
                                    .trend
                                    .map(|trend| trend.slug())
                                    .unwrap_or(self.tr("value.all"))
                            ),
                            "profiles-filter-trend",
                            self.profiles.filter.trend.is_some(),
                            cx.listener(|app, _, _, cx| {
                                app.profiles.filter.trend = next_trend(app.profiles.filter.trend);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            format!("{} ({hidden})", self.tr("profiles.hidden")),
                            "profiles-hidden",
                            self.profiles.filter.is_active(),
                            cx.listener(|app, _, _, cx| {
                                app.profiles.filter = ProfilesFilter::default();
                                app.view.search.set_text("");
                                cx.notify();
                            }),
                        )),
                );

                let mut list = div().flex().flex_col().gap_1();
                if visible.is_empty() {
                    list = list.child(empty_state(theme, self.tr("profiles.no_matches")));
                }
                for (index, entry) in visible.iter().enumerate() {
                    let selected = self.profiles.selected.as_ref() == Some(&entry.key);
                    let key = entry.key.clone();
                    list = list.child(
                        div()
                            .id(SharedString::from(format!("profile-entry-{index}")))
                            .debug_selector(move || format!("profile-entry-{index}"))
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
                                app.profiles.select(&key);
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
                                    .flex()
                                    .gap_2()
                                    .flex_wrap()
                                    .text_size(px(9.5))
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text_faint)
                                    .child(SharedString::from(format!(
                                        "{} · {} · {} · {} {}",
                                        entry.latest.lifecycle.slug(),
                                        entry.latest.confidence.level.slug(),
                                        entry.trend.state.slug(),
                                        self.tr("word.median"),
                                        entry
                                            .latest
                                            .summary
                                            .median
                                            .map(|value| format!("{value:.3}"))
                                            .unwrap_or_else(|| "-".to_string())
                                    ))),
                            ),
                    );
                }

                let detail = self.profiles.selected_entry().map(|entry| {
                    let comparison = entry.comparison();
                    let mut rows = vec![
                        (
                            self.tr("profiles.row.component"),
                            entry.key.component_id.clone(),
                            true,
                        ),
                        (
                            self.tr("profiles.row.metric"),
                            entry.key.metric_id.clone(),
                            true,
                        ),
                        (self.tr("profiles.row.unit"), entry.key.unit.clone(), false),
                        (
                            self.tr("profiles.row.workload"),
                            entry.key.workload.slug().to_string(),
                            false,
                        ),
                        (
                            self.tr("profiles.row.power"),
                            entry.key.power.slug().to_string(),
                            false,
                        ),
                        (
                            self.tr("profiles.row.revision"),
                            entry.latest.revision.to_string(),
                            true,
                        ),
                        (
                            self.tr("profiles.row.lifecycle"),
                            entry.latest.lifecycle.slug().to_string(),
                            false,
                        ),
                        (
                            self.tr("profiles.row.confidence"),
                            entry.latest.confidence.level.slug().to_string(),
                            false,
                        ),
                        (
                            self.tr("profiles.row.trend"),
                            entry.trend.state.slug().to_string(),
                            false,
                        ),
                        (
                            self.tr("profiles.row.direction"),
                            entry.trend.direction.slug().to_string(),
                            false,
                        ),
                        (
                            self.tr("profiles.row.median"),
                            entry
                                .latest
                                .summary
                                .median
                                .map(|value| format!("{value:.6}"))
                                .unwrap_or_else(|| "-".to_string()),
                            true,
                        ),
                        (
                            "MAD",
                            entry
                                .latest
                                .summary
                                .mad
                                .map(|value| format!("{value:.6}"))
                                .unwrap_or_else(|| "-".to_string()),
                            true,
                        ),
                        (
                            "IQR",
                            entry
                                .latest
                                .summary
                                .iqr
                                .map(|value| format!("{value:.6}"))
                                .unwrap_or_else(|| "-".to_string()),
                            true,
                        ),
                        (
                            "p05 / p95",
                            format!(
                                "{} / {}",
                                entry
                                    .latest
                                    .summary
                                    .p05
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".to_string()),
                                entry
                                    .latest
                                    .summary
                                    .p95
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".to_string())
                            ),
                            true,
                        ),
                        (
                            "EWMA",
                            entry
                                .latest
                                .summary
                                .ewma
                                .map(|value| format!("{value:.6}"))
                                .unwrap_or_else(|| "-".to_string()),
                            true,
                        ),
                        (
                            self.tr("profiles.row.valid_missing"),
                            format!(
                                "{} / {} ({:.1}% {})",
                                entry.latest.summary.valid,
                                entry.latest.summary.missing,
                                entry.latest.summary.coverage_percent,
                                self.tr("profiles.detail.coverage")
                            ),
                            true,
                        ),
                        (
                            self.tr("profiles.row.period"),
                            format!(
                                "{} .. {}",
                                hardwarescope::model::format_unix_ms_utc(
                                    entry.latest.period_start_ms
                                ),
                                hardwarescope::model::format_unix_ms_utc(
                                    entry.latest.period_end_ms
                                )
                            ),
                            true,
                        ),
                    ];
                    if let Some(drift) = &entry.latest.drift {
                        rows.push((
                            self.tr("profiles.row.drift"),
                            drift.explanation.clone(),
                            false,
                        ));
                    }
                    if let Some(comparison) = &comparison {
                        rows.push((
                            self.tr("profiles.row.comparison"),
                            format!(
                                "{}: {} · {} {} ({})",
                                self.tr("profiles.detail.compatible"),
                                self.tr(if comparison.compatible {
                                    "common.yes"
                                } else {
                                    "common.no"
                                }),
                                self.tr("profiles.detail.median_delta"),
                                comparison
                                    .median_delta
                                    .map(|value| format!("{value:+.6}"))
                                    .unwrap_or_else(|| "-".to_string()),
                                comparison
                                    .relative_median_change
                                    .map(|value| format!("{value:+.2}%"))
                                    .unwrap_or_else(|| "-".to_string())
                            ),
                            true,
                        ));
                    }
                    (rows, comparison)
                });

                let mut details = div().flex().flex_col().gap_2();
                if let Some((rows, comparison)) = detail {
                    let mut grid = div().flex().flex_wrap().gap_x_6().gap_y_2();
                    for (key, value, mono) in rows {
                        let mut cell = div().flex().flex_col().min_w_0();
                        cell = cell.child(
                            div()
                                .text_size(px(8.5))
                                .text_color(theme.text_faint)
                                .child(SharedString::from(key)),
                        );
                        cell = cell.child(
                            div()
                                .text_size(px(10.5))
                                .when(mono, |this| this.font_family(theme.mono_font.clone()))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(value)),
                        );
                        grid = grid.child(cell);
                    }
                    details = details.child(grid);
                    // Bounded baseline-vs-current history: one point per
                    // stored revision median, interactive like every chart.
                    if let Some(selected) = self.profiles.selected_entry() {
                        let chart_points: Vec<hardwarescope::history::SeriesPoint> = selected
                            .trend
                            .points
                            .iter()
                            .filter_map(|point| {
                                point
                                    .median
                                    .map(|median| hardwarescope::history::SeriesPoint {
                                        at_ms: point.at_ms,
                                        value: Some(median),
                                    })
                            })
                            .collect();
                        if !chart_points.is_empty() {
                            let entity = cx.entity();
                            let on_event =
                                move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
                                    entity.update(cx, |app, cx| {
                                        app.handle_chart_event("profiles-detail", event);
                                        cx.notify();
                                    });
                                };
                            details = details.child(interactive_chart(
                                theme,
                                "profiles-detail-chart",
                                vec![ChartSeries::new(
                                    selected.key.metric_id.clone(),
                                    chart_points,
                                    theme.accent,
                                    unit_from_symbol(&selected.key.unit),
                                )],
                                140.0,
                                self.view.chart_state("profiles-detail"),
                                on_event,
                            ));
                        }
                    }
                    if let Some(comparison) = comparison
                        && !comparison.compatible
                    {
                        details = details.child(
                            div().text_size(px(10.0)).text_color(theme.warning).child(
                                SharedString::from(format!(
                                    "{}: {}",
                                    self.tr("word.incomparable"),
                                    comparison
                                        .incompatibilities
                                        .iter()
                                        .map(|incompatibility| incompatibility.slug())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )),
                            ),
                        );
                    }
                    let selected = self.profiles.selected_entry().unwrap();
                    let mut reasons = div().flex().flex_wrap().gap_1();
                    for reason in &selected.latest.confidence.reasons {
                        reasons = reasons.child(tagged_chip(
                            theme,
                            reason.slug(),
                            format!("profiles-reason-{}", reason.slug()),
                            false,
                            cx.listener(|_, _, _, _| {}),
                        ));
                    }
                    details = details.child(reasons);
                    for limitation in &selected.latest.limitations {
                        details = details.child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_faint)
                                .child(SharedString::from(limitation.clone())),
                        );
                    }
                    if selected.trend.configuration_markers.is_empty() {
                        details = details.child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_faint)
                                .child(self.tr("profiles.no_markers")),
                        );
                    }
                    for marker in &selected.trend.configuration_markers {
                        details = details.child(
                            div().text_size(px(9.5)).text_color(theme.text_muted).child(
                                SharedString::from(format!(
                                    "{} · {} · {} · {}",
                                    hardwarescope::model::format_unix_ms_utc(marker.at_ms),
                                    marker.component_id,
                                    marker.category.slug(),
                                    marker.note
                                )),
                            ),
                        );
                    }
                } else {
                    details = details.child(empty_state(theme, self.tr("profiles.no_selection")));
                }

                content = content.child(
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
                                    self.tr("profiles.list"),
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
                                .child(card_header(theme, self.tr("profiles.details"), None))
                                .child(details),
                        ),
                );
            }
        }
        content
    }
}

fn next_lifecycle(
    current: Option<hardwarescope::profile::ProfileLifecycle>,
) -> Option<hardwarescope::profile::ProfileLifecycle> {
    use hardwarescope::profile::ProfileLifecycle;
    const ORDER: [ProfileLifecycle; 6] = [
        ProfileLifecycle::InsufficientObservations,
        ProfileLifecycle::Initial,
        ProfileLifecycle::Established,
        ProfileLifecycle::CandidateDrift,
        ProfileLifecycle::ConfirmedChange,
        ProfileLifecycle::Superseded,
    ];
    match current {
        None => Some(ORDER[0]),
        Some(current) => ORDER
            .iter()
            .position(|state| *state == current)
            .and_then(|index| ORDER.get(index + 1).copied()),
    }
}

fn next_trend(
    current: Option<hardwarescope::trends::TrendState>,
) -> Option<hardwarescope::trends::TrendState> {
    use hardwarescope::trends::TrendState;
    const ORDER: [TrendState; 4] = [
        TrendState::Insufficient,
        TrendState::Stable,
        TrendState::TemporaryDeviation,
        TrendState::PersistentChange,
    ];
    match current {
        None => Some(ORDER[0]),
        Some(current) => ORDER
            .iter()
            .position(|state| *state == current)
            .and_then(|index| ORDER.get(index + 1).copied()),
    }
}
