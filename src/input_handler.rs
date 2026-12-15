//! GPUI `EntityInputHandler` for HardwareScope's active text field.
//!
//! Text and selection offsets are UTF-16 code units per the trait contract;
//! `TextInput` stores UTF-8 byte offsets, so all conversions go through
//! `hardwarescope::text`. Bounds are not yet reported: IME candidate placement
//! falls back to the platform default until real text layout bounds are added.

use std::ops::Range;

use gpui::{
    Bounds, Context, EntityInputHandler, Pixels, Point, TextInputConfiguration, UTF16Selection,
    Window,
};

use hardwarescope::text::{byte_index_from_utf16, utf16_len};
use hardwarescope::ui_state::TextInput;

use crate::app::HardwareScopeApp;

impl HardwareScopeApp {
    /// The text field that currently owns text input.
    fn active_text_input(&mut self) -> Option<&mut TextInput> {
        if self.view.workspace_rename.is_some() {
            self.view.workspace_rename.as_mut().map(|(_, input)| input)
        } else if self.view.search_focused {
            Some(&mut self.view.search)
        } else {
            None
        }
    }
}

impl EntityInputHandler for HardwareScopeApp {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let input = self.active_text_input()?;
        let length = utf16_len(&input.text);
        let start = range.start.min(length);
        let end = range.end.clamp(start, length);
        *adjusted_range = Some(start..end);
        let start_byte = byte_index_from_utf16(&input.text, start);
        let end_byte = byte_index_from_utf16(&input.text, end);
        Some(input.text[start_byte..end_byte].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let input = self.active_text_input()?;
        let (range, reversed) = input.utf16_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        // Composition is committed directly; no marked text is retained.
        None
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.active_text_input() else {
            return;
        };
        match range {
            Some(range) => {
                let start = byte_index_from_utf16(&input.text, range.start);
                let end = byte_index_from_utf16(&input.text, range.end);
                input.replace_range(start, end, text);
            }
            None => input.insert(text),
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_text_in_range(range, new_text, window, cx);
        if let Some(selected) = new_selected_range
            && let Some(input) = self.active_text_input()
        {
            let start = byte_index_from_utf16(&input.text, selected.start);
            let end = byte_index_from_utf16(&input.text, selected.end);
            input.anchor = Some(start);
            input.cursor = end.max(start);
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.active_text_input() {
            let start = byte_index_from_utf16(&input.text, range_utf16.start);
            let end = byte_index_from_utf16(&input.text, range_utf16.end);
            input.anchor = Some(start);
            input.cursor = end.max(start);
            cx.notify();
        }
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.active_text_input().map(|input| utf16_len(&input.text))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.view.workspace_rename.is_some() || self.view.search_focused
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration::default()
    }

    fn text_input_editable_range(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.active_text_input()
            .map(|input| 0..utf16_len(&input.text))
    }
}
