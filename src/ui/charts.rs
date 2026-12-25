//! Interactive native GPUI charts.
//!
//! Pointer position is mapped to a real timestamp using the painted element
//! bounds and the actual elapsed timestamps of the samples. The crosshair,
//! nearest-sample dots, minimum/maximum markers and the multi-series tooltip
//! all derive from the same mapping; no hardware collection or database query
//! happens on pointer movement.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Background, Bounds, IntoElement, ParentElement, PathBuilder, Pixels, Rgba, SharedString,
    Styled, Window, canvas, div, point, prelude::*, px, quad, size,
};
use hardwarescope::history::{SeriesPoint, fraction_at, nearest_point, timestamp_at_fraction};
use hardwarescope::model::{Unit, format_unix_ms_utc};
use hardwarescope::ui_state::{ChartHover, ChartViewState};

use super::components::tagged_chip;
use super::theme::Theme;

/// Callback invoked by chart controls and pointer inspection.
type ChartCallback = Rc<dyn Fn(ChartEvent, &mut Window, &mut App)>;

/// One plotted series with its unit and legend label.
#[derive(Clone)]
pub struct ChartSeries {
    pub label: SharedString,
    pub points: Vec<SeriesPoint>,
    pub color: Rgba,
    pub unit: Unit,
}

impl ChartSeries {
    pub fn new(
        label: impl Into<SharedString>,
        points: Vec<SeriesPoint>,
        color: Rgba,
        unit: Unit,
    ) -> Self {
        Self {
            label: label.into(),
            points,
            color,
            unit,
        }
    }
}

/// Absolute time range in Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimeRange {
    pub fn new(start_ms: u64, end_ms: u64) -> Self {
        Self {
            start_ms: start_ms.min(end_ms),
            end_ms: start_ms.max(end_ms),
        }
    }

    pub fn span_ms(self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    pub fn as_tuple(self) -> (u64, u64) {
        (self.start_ms, self.end_ms)
    }
}

/// Interaction emitted by the chart controls or pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChartEvent {
    Hover(Option<ChartHover>),
    ZoomIn { full: TimeRange },
    ZoomOut { full: TimeRange },
    PanLeft { full: TimeRange },
    PanRight { full: TimeRange },
    ToggleFreeze { full: TimeRange },
    Reset,
}

/// Best-effort mapping from a persisted unit symbol to a display unit.
///
/// Unknown symbols (including milliseconds) stay [`Unit::Text`] so a value is
/// never silently rescaled or mislabelled.
pub fn unit_from_symbol(symbol: &str) -> Unit {
    match symbol.to_ascii_lowercase().as_str() {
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
        _ => Unit::Text,
    }
}

/// Combined data range of all series, if there is any sample.
pub fn data_range(series: &[ChartSeries]) -> Option<TimeRange> {
    let mut start = u64::MAX;
    let mut end = 0u64;
    let mut found = false;
    for series in series {
        for point in &series.points {
            start = start.min(point.at_ms);
            end = end.max(point.at_ms);
            found = true;
        }
    }
    if !found {
        return None;
    }
    if start == end {
        end = start + 1;
    }
    Some(TimeRange::new(start, end))
}

fn visible_range(full: TimeRange, view: &ChartViewState) -> TimeRange {
    let Some((start, end)) = view.zoom else {
        return full;
    };
    let start = start.clamp(full.start_ms, full.end_ms);
    let end = end.clamp(full.start_ms, full.end_ms);
    if end.saturating_sub(start) < 1000 {
        full
    } else {
        TimeRange::new(start, end)
    }
}

fn value_bounds(series: &[ChartSeries], range: TimeRange) -> Option<(f64, f64)> {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut found = false;
    for series in series {
        for point in &series.points {
            if point.at_ms < range.start_ms || point.at_ms > range.end_ms {
                continue;
            }
            if let Some(value) = point.value.filter(|value| value.is_finite()) {
                min = min.min(value);
                max = max.max(value);
                found = true;
            }
        }
    }
    if !found {
        return None;
    }
    if (max - min).abs() < f64::EPSILON {
        max = min + 1.0;
    }
    Some((min, max))
}

fn event_chip(
    theme: &Theme,
    label: &'static str,
    selector: String,
    event: ChartEvent,
    callback: ChartCallback,
) -> impl IntoElement {
    tagged_chip(theme, label, selector, false, move |_, window, cx| {
        callback(event, window, cx)
    })
}

/// Interactive line/area chart with axes, crosshair and tooltip.
pub fn interactive_chart(
    theme: &Theme,
    selector: &'static str,
    series: Vec<ChartSeries>,
    height: f32,
    view: ChartViewState,
    on_event: impl Fn(ChartEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let Some(full) = data_range(&series) else {
        return div()
            .h(px(height))
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.5))
            .text_color(theme.text_faint)
            .child(theme.tr("chart.no_samples"));
    };
    let range = visible_range(full, &view);
    let values = value_bounds(&series, range);
    let callback: ChartCallback = Rc::new(on_event);
    let bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));

    // Pointer tracking: bounds come from the paint phase of this same frame.
    let hover_callback = Rc::clone(&callback);
    let hover_bounds = Rc::clone(&bounds_cell);
    let leave_callback = Rc::clone(&callback);

    // Tooltip values from the nearest sample of every series.
    let inspection = view.hover.map(|hover| {
        let rows: Vec<(String, String, Rgba)> = series
            .iter()
            .map(|series| {
                let text = match nearest_point(&series.points, hover.timestamp_ms) {
                    Some(point) => point
                        .value
                        .map(|value| series.unit.format(value))
                        .unwrap_or_else(|| theme.tr("value.unavailable").to_string()),
                    None => theme.tr("chart.no_data").to_string(),
                };
                (series.label.to_string(), text, series.color)
            })
            .collect();
        (format_unix_ms_utc(hover.timestamp_ms), rows)
    });

    let paint_series = series.clone();
    let paint_hover = view.hover;
    let paint_bounds = Rc::clone(&bounds_cell);
    let grid_color = theme.border;
    let value_label = values.map(|(min, max)| {
        let unit = series
            .first()
            .map(|series| series.unit)
            .unwrap_or(Unit::Count);
        (unit.format(max), unit.format(min))
    });

    let mut tooltip = div().flex().items_center().flex_wrap().gap_3().h(px(18.0));
    if let Some((timestamp, rows)) = inspection {
        tooltip = tooltip.child(
            div()
                .font_family(theme.mono_font.clone())
                .text_size(px(9.0))
                .text_color(theme.text_faint)
                .child(timestamp),
        );
        for (label, value, color) in rows {
            tooltip = tooltip.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(5.0)).rounded_full().bg(color))
                    .child(
                        div()
                            .text_size(px(9.0))
                            .text_color(theme.text_muted)
                            .child(format!("{label}: {value}")),
                    ),
            );
        }
    }

    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(8.5))
                .font_family(theme.mono_font.clone())
                .text_color(theme.text_faint)
                .child(
                    value_label
                        .as_ref()
                        .map(|(max, _)| max.clone())
                        .unwrap_or_default(),
                )
                .child(if view.frozen {
                    format!(
                        "{} · {} s",
                        theme.tr("chart.frozen"),
                        range.span_ms() / 1000
                    )
                } else {
                    format!("{} · {} s", theme.tr("status.live"), range.span_ms() / 1000)
                }),
        )
        .child(
            div()
                .id(SharedString::from(format!("chart-{selector}")))
                .debug_selector(move || selector.to_string())
                .w_full()
                .h(px(height))
                .on_mouse_move(move |event: &gpui::MouseMoveEvent, window, cx| {
                    let Some(bounds) = hover_bounds.get() else {
                        return;
                    };
                    let width = f32::from(bounds.size.width);
                    if width <= 0.0 {
                        return;
                    }
                    let fraction = ((f32::from(event.position.x) - f32::from(bounds.origin.x))
                        / width)
                        .clamp(0.0, 1.0);
                    let timestamp_ms =
                        timestamp_at_fraction(fraction, range.start_ms, range.end_ms);
                    hover_callback(
                        ChartEvent::Hover(Some(ChartHover {
                            fraction,
                            timestamp_ms,
                        })),
                        window,
                        cx,
                    );
                })
                .on_hover(move |hovered, window, cx| {
                    if !*hovered {
                        leave_callback(ChartEvent::Hover(None), window, cx);
                    }
                })
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _cx| {
                            paint_bounds.set(Some(bounds));
                            paint_interactive(
                                bounds,
                                &paint_series,
                                range,
                                paint_hover,
                                grid_color,
                                window,
                            );
                        },
                    )
                    .size_full(),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(8.5))
                .font_family(theme.mono_font.clone())
                .text_color(theme.text_faint)
                .child(format_unix_ms_utc(range.start_ms))
                .child(format_unix_ms_utc(range.end_ms)),
        )
        .child(tooltip)
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1()
                .child(event_chip(
                    theme,
                    if view.frozen {
                        theme.tr("chip.live")
                    } else {
                        theme.tr("chip.freeze")
                    },
                    format!("chart-{selector}-freeze"),
                    ChartEvent::ToggleFreeze { full },
                    Rc::clone(&callback),
                ))
                .child(event_chip(
                    theme,
                    "−",
                    format!("chart-{selector}-zoom-out"),
                    ChartEvent::ZoomOut { full },
                    Rc::clone(&callback),
                ))
                .child(event_chip(
                    theme,
                    "+",
                    format!("chart-{selector}-zoom-in"),
                    ChartEvent::ZoomIn { full },
                    Rc::clone(&callback),
                ))
                .child(event_chip(
                    theme,
                    "←",
                    format!("chart-{selector}-pan-left"),
                    ChartEvent::PanLeft { full },
                    Rc::clone(&callback),
                ))
                .child(event_chip(
                    theme,
                    "→",
                    format!("chart-{selector}-pan-right"),
                    ChartEvent::PanRight { full },
                    Rc::clone(&callback),
                ))
                .child(event_chip(
                    theme,
                    theme.tr("chip.reset"),
                    format!("chart-{selector}-reset"),
                    ChartEvent::Reset,
                    callback,
                )),
        )
}

fn paint_interactive(
    bounds: Bounds<Pixels>,
    series: &[ChartSeries],
    range: TimeRange,
    hover: Option<ChartHover>,
    grid_color: Rgba,
    window: &mut Window,
) {
    for step in 1..4 {
        let y = bounds.origin.y + bounds.size.height * (step as f32 / 4.0);
        let grid: Background = grid_color.alpha(0.55).into();
        window.paint_quad(quad(
            Bounds {
                origin: point(bounds.origin.x, y),
                size: size(bounds.size.width, px(1.0)),
            },
            px(0.0),
            grid,
            px(0.0),
            gpui::transparent_black(),
            Default::default(),
        ));
    }

    let Some((min, max)) = value_bounds(series, range) else {
        return;
    };
    let value_span = max - min;
    let x_at = |at_ms: u64| {
        let fraction = fraction_at(at_ms, range.start_ms, range.end_ms).unwrap_or(0.0);
        bounds.origin.x + bounds.size.width * fraction
    };
    let y_at = |value: f64| {
        bounds.origin.y + bounds.size.height * (1.0 - ((value - min) / value_span) as f32)
    };

    for series in series {
        let visible: Vec<&SeriesPoint> = series
            .points
            .iter()
            .filter(|point| point.at_ms >= range.start_ms && point.at_ms <= range.end_ms)
            .collect();
        if visible.is_empty() {
            continue;
        }
        // Area fill for contiguous runs.
        let mut run: Vec<&SeriesPoint> = Vec::new();
        let mut runs: Vec<Vec<&SeriesPoint>> = Vec::new();
        for sample in visible.iter().copied() {
            if sample.value.is_some() {
                run.push(sample);
            } else if !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
        }
        if !run.is_empty() {
            runs.push(run);
        }
        for run in runs {
            if run.len() < 2 {
                continue;
            }
            let mut builder = PathBuilder::fill();
            builder.move_to(point(
                x_at(run[0].at_ms),
                bounds.origin.y + bounds.size.height,
            ));
            for sample in run.iter().copied() {
                if let Some(value) = sample.value {
                    builder.line_to(point(x_at(sample.at_ms), y_at(value)));
                }
            }
            builder.line_to(point(
                x_at(run[run.len() - 1].at_ms),
                bounds.origin.y + bounds.size.height,
            ));
            builder.close();
            if let Ok(path) = builder.build() {
                let fill: Background = series.color.alpha(0.10).into();
                window.paint_path(path, fill);
            }
        }
        // Line with gaps.
        let mut builder = PathBuilder::stroke(px(1.25));
        let mut started = false;
        for sample in visible.iter().copied() {
            match sample.value {
                Some(value) => {
                    let position = point(x_at(sample.at_ms), y_at(value));
                    if started {
                        builder.line_to(position);
                    } else {
                        builder.move_to(position);
                        started = true;
                    }
                }
                None => started = false,
            }
        }
        if let Ok(path) = builder.build() {
            let background: Background = series.color.into();
            window.paint_path(path, background);
        }

        // Minimum and maximum markers inside the visible range.
        let mut extremes: Option<(SeriesPoint, SeriesPoint)> = None;
        for sample in visible.iter().copied() {
            let sample = *sample;
            if let Some(value) = sample.value {
                extremes = Some(match extremes {
                    None => (sample, sample),
                    Some((low, high)) => (
                        if value < low.value.unwrap_or(f64::INFINITY) {
                            sample
                        } else {
                            low
                        },
                        if value > high.value.unwrap_or(f64::NEG_INFINITY) {
                            sample
                        } else {
                            high
                        },
                    ),
                });
            }
        }
        if let Some((low, high)) = extremes {
            let marker_background: Background = series.color.into();
            for (marker, value) in [(low, low.value), (high, high.value)] {
                if let Some(value) = value {
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(x_at(marker.at_ms) - px(2.0), y_at(value) - px(2.0)),
                            size: size(px(4.0), px(4.0)),
                        },
                        px(0.0),
                        marker_background,
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                }
            }
        }
    }

    if let Some(hover) = hover {
        let x = bounds.origin.x + bounds.size.width * hover.fraction.clamp(0.0, 1.0);
        let crosshair: Background = grid_color.alpha(0.9).into();
        window.paint_quad(quad(
            Bounds {
                origin: point(x, bounds.origin.y),
                size: size(px(1.0), bounds.size.height),
            },
            px(0.0),
            crosshair,
            px(0.0),
            gpui::transparent_black(),
            Default::default(),
        ));
        for series in series {
            let Some(nearest) = nearest_point(&series.points, hover.timestamp_ms) else {
                continue;
            };
            let Some(value) = nearest.value else {
                continue;
            };
            if nearest.at_ms < range.start_ms || nearest.at_ms > range.end_ms {
                continue;
            }
            let dot: Background = series.color.into();
            window.paint_quad(quad(
                Bounds {
                    origin: point(x_at(nearest.at_ms) - px(2.5), y_at(value) - px(2.5)),
                    size: size(px(5.0), px(5.0)),
                },
                px(2.5),
                dot,
                px(0.0),
                gpui::transparent_black(),
                Default::default(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::model::Unit;

    fn series(points: &[(u64, Option<f64>)]) -> ChartSeries {
        ChartSeries::new(
            "CPU",
            points
                .iter()
                .map(|(at, value)| SeriesPoint {
                    at_ms: *at,
                    value: *value,
                })
                .collect(),
            gpui::rgb(0x63a9ff),
            Unit::Percent,
        )
    }

    #[test]
    fn unit_symbols_map_without_rescaling() {
        assert_eq!(unit_from_symbol("percent"), Unit::Percent);
        assert_eq!(unit_from_symbol("%"), Unit::Percent);
        assert_eq!(unit_from_symbol("°C"), Unit::Celsius);
        assert_eq!(unit_from_symbol("Hz"), Unit::Hertz);
        assert_eq!(unit_from_symbol("W"), Unit::Watts);
        // Milliseconds are not seconds: the value stays raw.
        assert_eq!(unit_from_symbol("ms"), Unit::Text);
        assert_eq!(unit_from_symbol("unknown"), Unit::Text);
    }

    #[test]
    fn data_range_spans_all_series() {
        let chart = vec![
            series(&[(100, Some(1.0)), (300, Some(2.0))]),
            series(&[(200, Some(3.0)), (900, None)]),
        ];
        assert_eq!(data_range(&chart), Some(TimeRange::new(100, 900)));
        assert_eq!(data_range(&[]), None);
        // A single sample still has a usable non-zero range.
        let single = vec![series(&[(500, Some(1.0))])];
        assert_eq!(data_range(&single), Some(TimeRange::new(500, 501)));
    }

    #[test]
    fn visible_range_clamps_to_available_data() {
        let full = TimeRange::new(1000, 10_000);
        let mut view = ChartViewState::default();
        assert_eq!(visible_range(full, &view), full);
        view.zoom = Some((0, 5000));
        assert_eq!(visible_range(full, &view), TimeRange::new(1000, 5000));
        view.zoom = Some((9000, 20_000));
        assert_eq!(visible_range(full, &view), TimeRange::new(9000, 10_000));
        // A degenerate zoom falls back to the full range.
        view.zoom = Some((5000, 5000));
        assert_eq!(visible_range(full, &view), full);
    }

    #[test]
    fn value_bounds_ignore_gaps_and_clamp_flat_series() {
        let chart = vec![series(&[(100, Some(10.0)), (200, None), (300, Some(30.0))])];
        assert_eq!(
            value_bounds(&chart, TimeRange::new(0, 400)),
            Some((10.0, 30.0))
        );
        let flat = vec![series(&[(100, Some(5.0)), (200, Some(5.0))])];
        assert_eq!(
            value_bounds(&flat, TimeRange::new(0, 400)),
            Some((5.0, 6.0))
        );
        let gaps = vec![series(&[(100, None)])];
        assert_eq!(value_bounds(&gaps, TimeRange::new(0, 400)), None);
    }
}
