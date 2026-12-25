//! Firmware Intelligence workspace: platform identity, revision history,
//! imported FirmwareScope metadata and the neutral discrepancy matrix.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use crate::app::HardwareScopeApp;
use crate::app::query::QueryState;
use crate::ui::components::*;
use crate::ui::theme::Theme;

impl HardwareScopeApp {
    pub(crate) fn page_firmware(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut content = div().flex().flex_col().gap_4().child(page_header(
            theme,
            self.tr("nav.firmware"),
            self.tr("firmware.subtitle"),
        ));

        match &self.firmware.query.state {
            QueryState::Idle => {
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(card_header(theme, self.tr("firmware.status"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(self.tr("firmware.not_loaded")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("firmware.refresh"),
                            "firmware-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.firmware.refresh();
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
                                .child(self.tr("firmware.loading")),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("firmware.cancel"),
                            "firmware-cancel",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.firmware.query.cancel();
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
                        .child(card_header(theme, self.tr("firmware.failed"), None))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(error.clone())),
                        )
                        .child(tagged_chip(
                            theme,
                            self.tr("firmware.refresh"),
                            "firmware-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.firmware.refresh();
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
                        .child(empty_state(theme, self.tr("firmware.empty")))
                        .child(tagged_chip(
                            theme,
                            self.tr("firmware.refresh"),
                            "firmware-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.firmware.refresh();
                                cx.notify();
                            }),
                        )),
                );
            }
            QueryState::Ready => {
                let data = &self.firmware.data;
                let mut platforms = div().flex().items_center().gap_2().flex_wrap();
                for (index, platform) in data.platforms.iter().take(32).enumerate() {
                    let selected = data.selected_platform.as_deref() == Some(platform.as_str());
                    let platform = platform.clone();
                    platforms = platforms.child(tagged_chip(
                        theme,
                        platform.clone(),
                        match index {
                            0 => "firmware-platform-0",
                            1 => "firmware-platform-1",
                            2 => "firmware-platform-2",
                            _ => "firmware-platform-other",
                        },
                        selected,
                        cx.listener(move |app, _, _, cx| {
                            app.firmware.select_platform(&platform);
                            cx.notify();
                        }),
                    ));
                }
                content = content.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(platforms)
                        .child(div().flex_1())
                        .when(self.firmware.query.is_stale(), |this| {
                            this.child(badge(theme, self.tr("firmware.stale"), theme.warning))
                        })
                        .child(tagged_chip(
                            theme,
                            self.tr("firmware.refresh"),
                            "firmware-refresh",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.firmware.refresh();
                                cx.notify();
                            }),
                        )),
                );

                if let Some(platform) = &data.selected_platform {
                    content = content.child(
                        div()
                            .text_size(px(10.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(SharedString::from(format!(
                                "{}: {platform}",
                                self.tr("firmware.platform")
                            ))),
                    );
                }

                let current_rows: Vec<(&'static str, String, bool)> = match &data.latest_local {
                    Some(observation) => vec![
                        (
                            self.tr("firmware.row.platform_label"),
                            observation.platform_identity.clone(),
                            true,
                        ),
                        (
                            self.tr("firmware.row.vendor"),
                            observation
                                .firmware_vendor
                                .clone()
                                .unwrap_or_else(|| "-".into()),
                            false,
                        ),
                        (
                            self.tr("firmware.row.version"),
                            observation
                                .firmware_version
                                .clone()
                                .unwrap_or_else(|| "-".into()),
                            true,
                        ),
                        (
                            self.tr("firmware.row.revision"),
                            observation
                                .firmware_revision
                                .clone()
                                .unwrap_or_else(|| "-".into()),
                            true,
                        ),
                        (
                            self.tr("firmware.row.source"),
                            observation.source.as_str().to_string(),
                            false,
                        ),
                        (
                            self.tr("firmware.row.observed_at"),
                            hardwarescope::model::format_unix_ms_utc(observation.collected_at_ms),
                            true,
                        ),
                    ],
                    None => vec![(
                        self.tr("firmware.row.local_observation"),
                        self.tr("value.unavailable").into(),
                        false,
                    )],
                };
                let mut current = div().flex().flex_wrap().gap_x_6();
                for (key, value, mono) in current_rows {
                    current = current.child(
                        div()
                            .w(px(300.0))
                            .flex_1()
                            .min_w(px(220.0))
                            .child(kv(theme, key, value, mono)),
                    );
                }
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(card_header(theme, self.tr("firmware.current"), None))
                        .child(current),
                );

                let revisions: Vec<_> = data
                    .revisions
                    .iter()
                    .take(32)
                    .map(|revision| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .text_size(px(10.5))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text)
                                    .child(SharedString::from(format!(
                                        "{} · {} {}",
                                        revision.revision_label,
                                        revision.observation_count,
                                        self.tr("firmware.history.observations")
                                    ))),
                            )
                            .child(div().text_color(theme.text_muted).child(SharedString::from(
                                format!(
                                    "{} {} {} {}{}",
                                    self.tr("firmware.history.first"),
                                    hardwarescope::model::format_unix_ms_utc(
                                        revision.first_observed_ms
                                    ),
                                    self.tr("firmware.history.last"),
                                    hardwarescope::model::format_unix_ms_utc(
                                        revision.last_observed_ms
                                    ),
                                    match (
                                        revision.transition_uncertain_start_ms,
                                        revision.transition_uncertain_end_ms
                                    ) {
                                        (Some(start), Some(end)) => format!(
                                                " · {} {}..{} {} {}",
                                                self.tr("firmware.history.uncertain"),
                                                hardwarescope::model::format_unix_ms_utc(start),
                                                hardwarescope::model::format_unix_ms_utc(end),
                                                self.tr("firmware.history.from"),
                                                revision
                                                    .previous_revision
                                                    .as_deref()
                                                    .unwrap_or(self.tr("firmware.history.unknown"))
                                            ),
                                        _ => String::new(),
                                    }
                                ),
                            )))
                    })
                    .collect();
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(card_header(theme, self.tr("firmware.revisions"), None))
                        .children(revisions),
                );

                let imports: Vec<_> = data
                    .imports
                    .iter()
                    .take(32)
                    .map(|document| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .text_size(px(10.5))
                            .child(
                                div()
                                    .font_family(theme.mono_font.clone())
                                    .text_color(theme.text)
                                    .child(SharedString::from(format!(
                                        "{} · {} · {}",
                                        document.document_type,
                                        document.observation_domain,
                                        document.document_id
                                    ))),
                            )
                            .child(div().text_color(theme.text_muted).child(SharedString::from(
                                format!(
                                    "{} {} · {} · sha256 {}…",
                                    document.source_name,
                                    document.source_version,
                                    document.platform_identity,
                                    &document.document_sha256
                                        [..12.min(document.document_sha256.len())]
                                ),
                            )))
                    })
                    .collect();
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(card_header(theme, self.tr("firmware.imports"), None))
                        .when(imports.is_empty(), |this| {
                            this.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_faint)
                                    .child(self.tr("firmware.no_imports")),
                            )
                        })
                        .children(imports),
                );

                let discrepancies: Vec<_> = data
                    .discrepancies
                    .iter()
                    .map(|row| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(10.5))
                            .child(
                                div()
                                    .w(px(150.0))
                                    .text_color(theme.text)
                                    .child(SharedString::from(row.field.clone())),
                            )
                            .child(badge(
                                theme,
                                row.class.as_str(),
                                match row.class {
                                    hardwarescope::firmware::DiscrepancyClass::Consistent => {
                                        theme.success
                                    }
                                    hardwarescope::firmware::DiscrepancyClass::Different => {
                                        theme.warning
                                    }
                                    hardwarescope::firmware::DiscrepancyClass::Incomparable => {
                                        theme.text_faint
                                    }
                                    _ => theme.text_muted,
                                },
                            ))
                            .child(div().flex_1().text_color(theme.text_muted).child(
                                SharedString::from(format!(
                                    "local={:?} imported={:?} · {}",
                                    row.local, row.imported, row.explanation
                                )),
                            ))
                    })
                    .collect();
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(card_header(theme, self.tr("firmware.discrepancies"), None))
                        .children(discrepancies),
                );

                let observations: Vec<_> = data
                    .observations
                    .iter()
                    .take(16)
                    .map(|observation| {
                        div()
                            .text_size(px(10.5))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_muted)
                            .child(SharedString::from(format!(
                                "{} {} {} {}",
                                hardwarescope::model::format_unix_ms_utc(
                                    observation.collected_at_ms
                                ),
                                observation.source.as_str(),
                                observation.firmware_version.as_deref().unwrap_or("-"),
                                observation.firmware_revision.as_deref().unwrap_or("-")
                            )))
                    })
                    .collect();
                content = content.child(
                    panel(theme)
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(card_header(theme, self.tr("firmware.observations"), None))
                        .children(observations),
                );
            }
        }

        content
    }
}
