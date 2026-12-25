//! Reusable GPUI components for the HardwareScope workspace.

use std::rc::Rc;

use gpui::{
    App, Background, Bounds, ClickEvent, FontWeight, IntoElement, KeyDownEvent, ParentElement,
    PathBuilder, Rgba, SharedString, Styled, Window, canvas, div, point, prelude::*, px, quad,
    relative, rgb, size,
};
use hardwarescope::history::SeriesPoint;
use hardwarescope::model::Availability;

use super::theme::Theme;

/// Shared click/activation callback.
type ClickCallback = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Base panel surface.
pub fn panel(theme: &Theme) -> gpui::Div {
    div()
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .rounded_lg()
}

pub fn page_header(theme: &Theme, title: &'static str, subtitle: &'static str) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .mb_6()
        .child(
            div()
                .text_size(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(theme.text_muted)
                .child(subtitle),
        )
}

pub fn section_title(theme: &Theme, title: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text_faint)
        .child(title.into())
}

pub fn card_header(theme: &Theme, title: &'static str, hint: Option<String>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .child(title),
        )
        .when_some(hint, |this, hint| {
            this.child(
                div()
                    .text_size(px(11.0))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_faint)
                    .child(hint),
            )
        })
}

/// Key/value row used throughout the inventory pages.
pub fn kv(
    theme: &Theme,
    key: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
) -> impl IntoElement {
    let value = value.into();
    let is_unavailable = value == theme.tr("value.unavailable");
    div()
        .flex()
        .items_start()
        .justify_between()
        .gap_4()
        .py_1p5()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .text_right()
                .text_size(px(12.0))
                .text_color(if is_unavailable {
                    theme.text_faint
                } else {
                    theme.text
                })
                .when(mono, |this| this.font_family(theme.mono_font.clone()))
                .child(value),
        )
}

pub fn badge(_theme: &Theme, text: impl Into<SharedString>, color: Rgba) -> impl IntoElement {
    div()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(color.alpha(0.14))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(text.into())
}

pub fn availability_color(theme: &Theme, availability: Availability) -> Rgba {
    match availability {
        Availability::Available => theme.success,
        Availability::PermissionRestricted => theme.warning,
        Availability::Stale | Availability::TemporarilyUnavailable | Availability::NotSampled => {
            theme.text_muted
        }
        Availability::InvalidReading
        | Availability::DeviceDisconnected
        | Availability::Unsupported
        | Availability::Disabled => theme.text_faint,
    }
}

pub fn availability_badge(theme: &Theme, availability: Availability) -> impl IntoElement {
    badge(
        theme,
        availability.as_str().replace('_', " "),
        availability_color(theme, availability),
    )
}

/// Compact KPI tile.
pub fn stat_card(
    theme: &Theme,
    label: &'static str,
    value: String,
    availability: Availability,
    accent: Rgba,
    compact: bool,
) -> impl IntoElement {
    let available = availability.is_available();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p(if compact { px(10.0) } else { px(16.0) })
        .min_w(px(if compact { 150.0 } else { 180.0 }))
        .flex_1()
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .rounded_lg()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child(label),
                )
                .child(div().size(px(6.0)).rounded_full().bg(if available {
                    accent
                } else {
                    theme.text_faint
                })),
        )
        .child(
            div()
                .text_size(px(if compact { 18.0 } else { 21.0 }))
                .font_family(theme.mono_font.clone())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if available {
                    theme.text
                } else {
                    theme.text_faint
                })
                .text_ellipsis()
                .child(value),
        )
}

/// Horizontal proportion bar. `fraction` is 0.0..=1.0.
pub fn bar(theme: &Theme, fraction: Option<f64>, color: Rgba) -> impl IntoElement {
    let width = fraction.unwrap_or(0.0).clamp(0.0, 1.0) as f32;
    div()
        .w_full()
        .h(px(5.0))
        .rounded_full()
        .bg(theme.surface_alt)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(if fraction.is_some() {
                    color
                } else {
                    theme.text_faint
                })
                .w(relative(width)),
        )
}

pub fn empty_state(theme: &Theme, text: &'static str) -> impl IntoElement {
    div()
        .w_full()
        .py_8()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(theme.text_faint)
        .child(text)
}

pub fn action_button(
    theme: &Theme,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover = theme.surface_hover;
    let label: SharedString = label.into();
    let selector = label.clone();
    let accessible_label = label.clone();
    #[cfg(test)]
    crate::ui::a11y::record(
        format!("action-{label}"),
        "button",
        accessible_label.to_string(),
    );
    let on_click: ClickCallback = Rc::new(on_click);
    let click_callback = Rc::clone(&on_click);
    let key_callback = Rc::clone(&on_click);
    div()
        .id(SharedString::from(format!("action-{label}")))
        .focusable()
        .tab_stop(true)
        .role(gpui::Role::Button)
        .aria_label(accessible_label)
        .debug_selector(move || format!("action-{selector}"))
        .px_3()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border_strong)
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text)
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .on_click(move |event, window, cx| click_callback(event, window, cx))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_callback(&ClickEvent::default(), window, cx);
            }
        })
        .child(label)
}

pub fn primary_button(
    theme: &Theme,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let accent = theme.accent;
    let label: SharedString = label.into();
    let accessible_label = label.clone();
    #[cfg(test)]
    crate::ui::a11y::record(
        format!("primary-{label}"),
        "button",
        accessible_label.clone().to_string(),
    );
    div()
        .id(SharedString::from(format!("primary-{}", label)))
        .role(gpui::Role::Button)
        .aria_label(accessible_label)
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(accent)
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if theme.is_dark() {
            rgb(0x0b1220)
        } else {
            rgb(0xffffff)
        })
        .cursor_pointer()
        .hover(move |this| this.opacity(0.9))
        .on_click(on_click)
        .child(label)
}

pub fn chip(
    theme: &Theme,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    chip_inner(theme, label.into(), None, active, on_click)
}

/// Chip with an explicit stable debug selector (used by interaction tests).
pub fn tagged_chip(
    theme: &Theme,
    label: impl Into<SharedString>,
    selector: impl Into<String>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    chip_inner(theme, label.into(), Some(selector.into()), active, on_click)
}

fn chip_inner(
    theme: &Theme,
    label: SharedString,
    selector: Option<String>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let debug_label = label.clone();
    let element_id = selector
        .clone()
        .unwrap_or_else(|| format!("chip-{debug_label}"));
    let accessible_label = label.clone();
    #[cfg(test)]
    crate::ui::a11y::record(
        format!("chip-{debug_label}"),
        "button",
        accessible_label.to_string(),
    );
    let on_click: ClickCallback = Rc::new(on_click);
    let click_callback = Rc::clone(&on_click);
    let key_callback = Rc::clone(&on_click);
    let (background, text_color) = if active {
        (theme.accent_soft, theme.accent)
    } else {
        (theme.surface_alt, theme.text_muted)
    };
    div()
        .id(SharedString::from(element_id))
        .focusable()
        .tab_stop(true)
        .role(gpui::Role::Button)
        .aria_label(accessible_label)
        .debug_selector(move || format!("chip-{debug_label}"))
        .when_some(selector, |this, selector| {
            this.debug_selector(move || selector.clone())
        })
        .px_2p5()
        .py_1()
        .rounded_md()
        .bg(background)
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        .text_size(px(11.0))
        .text_color(text_color)
        .cursor_pointer()
        .hover(move |this| this.bg(theme.surface_hover))
        .on_click(move |event, window, cx| click_callback(event, window, cx))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_callback(&ClickEvent::default(), window, cx);
            }
        })
        .child(label)
}

/// Sidebar entry with a consistent typographic marker.
pub fn nav_item(
    theme: &Theme,
    marker: &'static str,
    icon: &'static str,
    label: impl Into<SharedString>,
    selected: bool,
    collapsed: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    let accessible_label = label.clone();
    #[cfg(test)]
    crate::ui::a11y::record(
        format!("nav-{marker}"),
        "button",
        accessible_label.to_string(),
    );
    let hover = theme.surface_hover;
    let accent = theme.accent;
    let on_click: ClickCallback = Rc::new(on_click);
    let click_callback = Rc::clone(&on_click);
    let key_callback = Rc::clone(&on_click);
    div()
        .id(SharedString::from(format!("nav-{}", label)))
        .focusable()
        .tab_stop(true)
        .role(gpui::Role::Button)
        .aria_label(accessible_label)
        .debug_selector(move || format!("nav-{marker}"))
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .cursor_pointer()
        .bg(if selected {
            theme.accent_soft
        } else {
            theme.surface
        })
        .when(selected, |this| this.border_l_2().border_color(accent))
        .hover(move |this| this.bg(hover))
        .on_click(move |event, window, cx| click_callback(event, window, cx))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_callback(&ClickEvent::default(), window, cx);
            }
        })
        .child(
            div()
                .flex_shrink_0()
                .w(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                // GPUI draws an SVG only when the element itself has a color.
                .child(
                    gpui::svg()
                        .path(icon)
                        .size(px(15.0))
                        .text_color(if selected { accent } else { theme.text_faint }),
                ),
        )
        .when(!collapsed, |this| {
            this.child(
                div()
                    .text_size(px(12.0))
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.text_muted
                    })
                    .child(label),
            )
        })
}

/// Multi-series chart with shared normalization and one legend color per
/// series. Area fill is used only for a single series.
pub fn multi_line_chart(
    theme: &Theme,
    series: Vec<(Vec<SeriesPoint>, Rgba)>,
    height: f32,
) -> impl IntoElement {
    let grid_color = theme.border;
    div().w_full().h(px(height)).child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _cx| {
                paint_chart(bounds, &series, grid_color, window);
            },
        )
        .size_full(),
    )
}

fn paint_chart(
    bounds: Bounds<gpui::Pixels>,
    series: &[(Vec<SeriesPoint>, Rgba)],
    grid_color: Rgba,
    window: &mut Window,
) {
    // Horizontal grid lines.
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

    let values: Vec<f64> = series
        .iter()
        .flat_map(|(points, _)| points.iter().filter_map(|point| point.value))
        .collect();
    if values.len() < 2 {
        return;
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let range = if (max - min).abs() < f64::EPSILON {
        1.0
    } else {
        max - min
    };
    let single = series.len() == 1;

    for (points, color) in series.iter() {
        if points.is_empty() {
            continue;
        }
        let denominator = (points.len() - 1).max(1) as f32;
        let x_at = |point_index: usize| {
            bounds.origin.x + bounds.size.width * (point_index as f32 / denominator)
        };
        let y_at = |value: f64| {
            bounds.origin.y + bounds.size.height * (1.0 - ((value - min) / range) as f32)
        };

        if single {
            // Area fill for each contiguous run of available values.
            let mut run_start: Option<usize> = None;
            let mut runs: Vec<(usize, usize)> = Vec::new();
            for (point_index, sample) in points.iter().enumerate() {
                match (sample.value.is_some(), run_start) {
                    (true, None) => run_start = Some(point_index),
                    (false, Some(start)) => {
                        if point_index > start + 1 {
                            runs.push((start, point_index - 1));
                        }
                        run_start = None;
                    }
                    _ => {}
                }
            }
            if let Some(start) = run_start
                && points.len() > start + 1
            {
                runs.push((start, points.len() - 1));
            }
            for (start, end) in runs {
                let mut builder = PathBuilder::fill();
                builder.move_to(point(x_at(start), bounds.origin.y + bounds.size.height));
                for (offset, sample) in points[start..=end].iter().enumerate() {
                    if let Some(value) = sample.value {
                        builder.line_to(point(x_at(start + offset), y_at(value)));
                    }
                }
                builder.line_to(point(x_at(end), bounds.origin.y + bounds.size.height));
                builder.close();
                if let Ok(path) = builder.build() {
                    let fill: Background = color.alpha(0.10).into();
                    window.paint_path(path, fill);
                }
            }
        }

        // Line, broken at gaps.
        let mut builder = PathBuilder::stroke(px(if single { 1.5 } else { 1.25 }));
        let mut started = false;
        for (point_index, sample) in points.iter().enumerate() {
            match sample.value {
                Some(value) => {
                    let position = point(x_at(point_index), y_at(value));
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
            let background: Background = (*color).into();
            window.paint_path(path, background);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::config::Language;

    #[test]
    fn availability_colors_are_semantic() {
        let theme = Theme::dark(Language::English);
        assert_eq!(
            availability_color(&theme, Availability::Available),
            theme.success
        );
        assert_eq!(
            availability_color(&theme, Availability::PermissionRestricted),
            theme.warning
        );
        assert_eq!(
            availability_color(&theme, Availability::Unsupported),
            theme.text_faint
        );
    }
}
