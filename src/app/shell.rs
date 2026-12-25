//! Application window shell: sidebar, search field, top/status bars and the
//! root `Render` implementation.
//!
//! These views share the single `HardwareScopeApp` entity; the compact window
//! is a separate second window over the same entity.

use super::*;

impl HardwareScopeApp {
    fn sidebar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.view.sidebar_collapsed;
        let lang = self.lang();
        let mut navigation = div()
            .id("sidebar-navigation")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .p_2()
            .overflow_y_scroll();
        for page in Page::ALL {
            let selected = self.view.page == page;
            navigation = navigation.child(nav_item(
                theme,
                page.marker(),
                page.icon(),
                t(lang, page.label_key()),
                selected,
                collapsed,
                cx.listener(move |app, _, _, cx| {
                    app.navigate(page);
                    cx.notify();
                }),
            ));
        }
        div()
            .w(px(if collapsed { 64.0 } else { 216.0 }))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .px_3()
                    .py_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(26.0))
                            .rounded_md()
                            .bg(theme.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(gpui::rgb(0x0b1220))
                            .child("HS"),
                    )
                    .when(!collapsed, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text)
                                        .child("HardwareScope"),
                                )
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .font_family(theme.mono_font.clone())
                                        .text_color(theme.text_faint)
                                        .child(format!("v{}", hardwarescope::VERSION)),
                                ),
                        )
                    }),
            )
            .child(navigation)
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.border)
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(compact_action(
                        theme,
                        collapsed,
                        "«",
                        self.tr("settings.sidebar"),
                        cx.listener(|app, _, _, cx| {
                            app.toggle_sidebar();
                            cx.notify();
                        }),
                    ))
                    .child(compact_action(
                        theme,
                        collapsed,
                        "THM",
                        self.tr("common.theme"),
                        cx.listener(|app, _, _, cx| {
                            app.cycle_theme();
                            cx.notify();
                        }),
                    ))
                    .child(compact_action(
                        theme,
                        collapsed,
                        "LNG",
                        self.tr("common.language"),
                        cx.listener(|app, _, _, cx| {
                            app.cycle_language();
                            cx.notify();
                        }),
                    )),
            )
    }

    fn search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.view.search_focused;
        #[cfg(test)]
        crate::ui::a11y::record("global-search", "text_input", "Search");
        let input_entity = cx.entity();
        let input_focus = self.focus_handle.clone();
        let layout_cell = std::rc::Rc::clone(&self.search_layout);
        let bounds_cell = std::rc::Rc::clone(&self.search_bounds);
        let layout_color = theme.text;
        let placeholder = self.tr("common.search");
        let text = self.view.search.text.clone();
        let layout_text = text.clone();
        let cursor = self.view.search.cursor;
        let mut rendered = text.clone();
        if focused {
            rendered.insert(cursor.min(rendered.len()), '▌');
        }
        if rendered.is_empty() {
            rendered = placeholder.to_string();
        }
        div()
            .id("global-search")
            .relative()
            .role(gpui::Role::TextInput)
            .aria_label("Search")
            .debug_selector(|| "global-search".to_string())
            .flex()
            .items_center()
            .gap_2()
            .w(px(300.0))
            .px_3()
            .py_1p5()
            .rounded_md()
            .bg(theme.surface_alt)
            .border_1()
            .border_color(if focused { theme.accent } else { theme.border })
            .cursor_text()
            .on_click(cx.listener(|app, _, window, cx| {
                app.view.search_focused = true;
                window.focus(&app.focus_handle, cx);
                cx.notify();
            }))
            .child(
                div()
                    .font_family(theme.mono_font.clone())
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(">"),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        // Register the entity as the IME/text input handler for
                        // this element while the field's focus handle is active,
                        // and record the real shaped line for bounds queries.
                        let font = window.text_style().font();
                        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
                        let run = gpui::TextRun {
                            len: layout_text.len(),
                            font,
                            color: layout_color.into(),
                            ..Default::default()
                        };
                        let line = window.text_system().shape_line(
                            layout_text.clone().into(),
                            font_size,
                            &[run],
                            None,
                        );
                        *layout_cell.borrow_mut() = Some(line);
                        bounds_cell.set(Some(bounds));
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, input_entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(if text.is_empty() {
                        theme.text_faint
                    } else {
                        theme.text
                    })
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(rendered),
            )
    }

    fn top_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let interval = self.settings.sampling_interval_ms;
        let paused = self.view.paused;
        div()
            .h(px(54.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .child(self.search_field(theme, cx))
            .child(div().flex_1())
            .child(chip(
                theme,
                if paused {
                    self.tr("common.resume")
                } else {
                    self.tr("common.pause")
                },
                paused,
                cx.listener(|app, _, _, cx| {
                    app.toggle_pause();
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                format!("{interval} ms"),
                false,
                cx.listener(|app, _, _, cx| {
                    app.cycle_interval();
                    cx.notify();
                }),
            ))
            .child(chip(
                theme,
                if self.theme.is_dark() {
                    "DARK"
                } else {
                    "LIGHT"
                },
                false,
                cx.listener(|app, _, _, cx| {
                    app.cycle_theme();
                    cx.notify();
                }),
            ))
    }

    fn status_bar(&self, theme: &Theme) -> impl IntoElement {
        let dropped = self
            .engine
            .as_ref()
            .map(|engine| engine.replaced_snapshots())
            .unwrap_or(0);
        let errors = self.snapshot.errors.len();
        let alerts = self.settings.alerts.len();
        div()
            .h(px(26.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_4()
            .px_4()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .font_family(theme.mono_font.clone())
            .text_size(px(10.0))
            .text_color(theme.text_faint)
            .child(format!(
                "{}: {}",
                self.tr("status.sampling"),
                if self.view.paused {
                    self.tr("status.paused")
                } else {
                    self.tr("status.live")
                }
            ))
            .child(format!(
                "{} {} ms",
                self.tr("status.interval"),
                self.settings.sampling_interval_ms
            ))
            .child(format!("{} {dropped}", self.tr("status.dropped")))
            .child(format!("{} {errors}", self.tr("status.errors")))
            .child(format!("{} {alerts}", self.tr("status.alerts")))
            .when(!self.status_message.is_empty(), |this| {
                this.child(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .text_color(theme.text_muted)
                        .child(self.status_message.clone()),
                )
            })
            .child(div().flex_1())
            .child(format!("HardwareScope v{}", hardwarescope::VERSION))
    }
}

fn compact_action(
    theme: &Theme,
    collapsed: bool,
    marker: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover = theme.surface_hover;
    div()
        .id(format!("compact-{marker}"))
        .debug_selector(move || format!("compact-{marker}"))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .on_click(on_click)
        .child(
            div()
                .w(px(24.0))
                .font_family(theme.mono_font.clone())
                .text_size(px(9.5))
                .text_color(theme.text_faint)
                .child(marker),
        )
        .when(!collapsed, |this| {
            this.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(label),
            )
        })
}

pub(super) fn state_key(state: hardwarescope::model::Availability) -> &'static str {
    match state {
        hardwarescope::model::Availability::Available => "common.available",
        hardwarescope::model::Availability::Unsupported => "common.unsupported",
        hardwarescope::model::Availability::PermissionRestricted => "common.permission_restricted",
        hardwarescope::model::Availability::TemporarilyUnavailable => {
            "common.temporarily_unavailable"
        }
        hardwarescope::model::Availability::Stale => "common.stale",
        hardwarescope::model::Availability::DeviceDisconnected => "common.device_disconnected",
        hardwarescope::model::Availability::InvalidReading => "common.invalid_reading",
        hardwarescope::model::Availability::NotSampled => "common.not_sampled",
        hardwarescope::model::Availability::Disabled => "common.disabled",
    }
}

impl Render for HardwareScopeApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::ui::a11y::clear();
        let theme = self.theme.clone();
        div()
            .flex()
            .size_full()
            .bg(theme.bg)
            .text_color(theme.text)
            .font_family(theme.ui_font.clone())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(self.sidebar(&theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.top_bar(&theme, cx))
                    .when(self.view.command_palette_open, |this| {
                        this.child(self.command_palette(&theme, cx))
                    })
                    .child(
                        div()
                            .id("main-content-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(div().p_5().child(self.render_page(&theme, cx))),
                    )
                    .child(self.status_bar(&theme)),
            )
    }
}
