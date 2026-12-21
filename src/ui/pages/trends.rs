//! Health Trends workspace: longitudinal medians, persistence states,
//! direction and configuration associations.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use hardwarescope::model::Unit;
use hardwarescope::trends::{TrendDirection, TrendState};

use crate::app::HardwareScopeApp;
use crate::app::trends::TrendsState;
use crate::ui::charts::{ChartSeries, interactive_chart};
use crate::ui::components::*;
use crate::ui::theme::Theme;

fn chart_unit(unit: &str) -> Unit {
    match unit.to_ascii_lowercase().as_str() {
        "percent" | "%" => Unit::Percent,
        "celsius" | "°c" => Unit::Celsius,
        "hz" | "hertz" => Unit::Hertz,
        "w" | "watts" => Unit::Watts,
        "v" | "volts" => Unit::Volts,
        "a" | "amperes" => Unit::Amperes,
        "rpm" => Unit::Rpm,
        "bytes" | "b" => Unit::Bytes,
        "bytes/s" | "b/s" => Unit::BytesPerSecond,
        "j" | "joules" => Unit::Joules,
        "s" | "seconds" => Unit::Seconds,
        // Milliseconds and unknown units stay raw: converting them would
        // mislabel the values.
        _ => Unit::Text,
    }
}

fn next_state(current: Option<TrendState>) -> Option<TrendState> {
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

fn next_direction(current: Option<TrendDirection>) -> Option<TrendDirection> {
    const ORDER: [TrendDirection; 4] = [
        TrendDirection::Rising,
        TrendDirection::Falling,
        TrendDirection::Flat,
        TrendDirection::Unknown,
    ];
    match current {
        None => Some(ORDER[0]),
        Some(current) => ORDER
            .iter()
            .position(|direction| *direction == current)
            .and_then(|index| ORDER.get(index + 1).copied()),
    }
}

impl HardwareScopeApp {
    pub(crate) fn page_trends(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut header = div().flex().items_center().gap_2().child(page_header(
            theme,
            self.tr("nav.trends"),
            self.tr("trends.subtitle"),
        ));
        if self.trends.is_stale() {
            header = header.child(tagged_chip(
                theme,
                self.tr("trends.stale"),
                "trends-stale",
                true,
                cx.listener(|_, _, _, _| {}),
            ));
        }
        let mut content = div().flex().flex_col().gap_4().child(header);

        match &self.trends.state {
            TrendsState::Idle => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(card_header(theme, self.tr("trends.status"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(self.tr("trends.not_loaded")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("trends.refresh"),
                            "trends-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.trends.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            TrendsState::Loading => {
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
                                .child(self.tr("trends.loading")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("trends.cancel"),
                            "trends-cancel",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.trends.cancel();
                                cx.notify();
                            }),
                        )),
                );
            }
            TrendsState::Failed(error) => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .border_color(theme.warning)
                        .child(card_header(theme, self.tr("trends.failed"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(error.clone())),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("trends.refresh"),
                            "trends-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.trends.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            TrendsState::Empty => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(empty_state(theme, self.tr("trends.empty")))
                        .child(tagged_chip(
                            theme,
                            self.tr("trends.refresh"),
                            "trends-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.trends.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            TrendsState::Ready => {
                let visible = self.trends.visible_matching(&self.view.search.text);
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
                                self.tr("trends.state"),
                                self.trends
                                    .filter
                                    .state
                                    .map(|state| state.slug())
                                    .unwrap_or("all")
                            ),
                            "trends-filter-state",
                            self.trends.filter.state.is_some(),
                            cx.listener(|app, _, _, cx| {
                                app.trends.filter.state = next_state(app.trends.filter.state);
                                cx.notify();
                            }),
                        ))
                        .child(tagged_chip(
                            theme,
                            format!(
                                "{}: {}",
                                self.tr("trends.direction"),
                                self.trends
                                    .filter
                                    .direction
                                    .map(|direction| direction.slug())
                                    .unwrap_or("all")
                            ),
                            "trends-filter-direction",
                            self.trends.filter.direction.is_some(),
                            cx.listener(|app, _, _, cx| {
                                app.trends.filter.direction =
                                    next_direction(app.trends.filter.direction);
                                cx.notify();
                            }),
                        )),
                );

                let mut list = div().flex().flex_col().gap_1();
                if visible.is_empty() {
                    list = list.child(empty_state(theme, self.tr("trends.no_matches")));
                }
                for (index, entry) in visible.iter().enumerate() {
                    let selected = self.trends.selected.as_ref() == Some(&entry.key);
                    let key = entry.key.clone();
                    list = list.child(
                        div()
                            .id(SharedString::from(format!("trend-entry-{index}")))
                            .debug_selector(move || format!("trend-entry-{index}"))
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
                                app.trends.select(&key);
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
                                    .text_color(theme.text_faint)
                                    .child(SharedString::from(format!(
                                        "{} · {} · shifts {} · {} revisions · median {}",
                                        entry.trend.state.slug(),
                                        entry.trend.direction.slug(),
                                        entry.trend.consecutive_shift,
                                        entry.trend.points.len(),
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

                let detail = self.trends.selected_entry().map(|entry| {
                    let points: Vec<hardwarescope::history::SeriesPoint> = entry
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
                    let series = ChartSeries::new(
                        entry.key.metric_id.clone(),
                        points,
                        theme.accent,
                        chart_unit(&entry.key.unit),
                    );
                    let entity = cx.entity();
                    let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
                        entity.update(cx, |app, cx| {
                            app.handle_chart_event("health-trend", event);
                            cx.notify();
                        });
                    };
                    let chart = interactive_chart(
                        theme,
                        "health-trend-chart",
                        vec![series],
                        150.0,
                        self.view.chart_state("health-trend"),
                        on_event,
                    );
                    (entry, chart)
                });

                let mut details = div().flex().flex_col().gap_2();
                if let Some((entry, chart)) = detail {
                    details = details
                        .child(
                            div().flex().items_center().gap_2().flex_wrap().child(
                                div()
                                    .text_size(px(10.5))
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text_muted)
                                    .child(SharedString::from(format!(
                                        "reference {} · latest {} · change {}",
                                        entry
                                            .trend
                                            .reference_median
                                            .map(|value| format!("{value:.3}"))
                                            .unwrap_or_else(|| "-".to_string()),
                                        entry
                                            .trend
                                            .latest_median
                                            .map(|value| format!("{value:.3}"))
                                            .unwrap_or_else(|| "-".to_string()),
                                        entry
                                            .trend
                                            .relative_change_percent
                                            .map(|value| format!("{value:+.2}%"))
                                            .unwrap_or_else(|| "-".to_string())
                                    ))),
                            ),
                        )
                        .child(chart)
                        .child(card_header(theme, self.tr("trends.points"), None));
                    for point in entry.trend.points.iter().rev().take(50) {
                        details = details.child(
                            div()
                                .text_size(px(9.5))
                                .font_family(theme.mono_font.clone())
                                .text_color(if point.shifted {
                                    theme.warning
                                } else {
                                    theme.text_faint
                                })
                                .child(SharedString::from(format!(
                                    "r{:<3} {} median={} mad={} coverage={:.1}% valid={} {}{}",
                                    point.revision,
                                    hardwarescope::model::format_unix_ms_utc(point.at_ms),
                                    point
                                        .median
                                        .map(|value| format!("{value:.3}"))
                                        .unwrap_or_else(|| "-".to_string()),
                                    point
                                        .mad
                                        .map(|value| format!("{value:.3}"))
                                        .unwrap_or_else(|| "-".to_string()),
                                    point.coverage_percent,
                                    point.valid,
                                    point.lifecycle.slug(),
                                    if point.shifted { " · SHIFT" } else { "" }
                                ))),
                        );
                    }
                    details = details.child(card_header(theme, self.tr("trends.markers"), None));
                    if entry.trend.configuration_markers.is_empty() {
                        details = details.child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_faint)
                                .child(self.tr("trends.no_markers")),
                        );
                    }
                    for marker in &entry.trend.configuration_markers {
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
                    for limitation in &entry.trend.limitations {
                        details = details.child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_faint)
                                .child(SharedString::from(limitation.clone())),
                        );
                    }
                } else {
                    details = details.child(empty_state(theme, self.tr("trends.no_selection")));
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
                                    self.tr("trends.list"),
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
                                .child(card_header(theme, self.tr("trends.details"), None))
                                .child(details),
                        ),
                );
            }
        }
        content
    }
}
