//! Design tokens for the HardwareScope workspace.
//!
//! Two intentionally designed palettes (dark and light) share the same
//! semantic roles so every component adapts without per-page conditionals.

use gpui::{Rgba, SharedString, rgb};
use hardwarescope::config::ResolvedTheme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub mode: ThemeMode,
    /// Font family resolved from the fonts actually installed on the system.
    pub ui_font: SharedString,
    pub mono_font: SharedString,
    pub bg: Rgba,
    pub surface: Rgba,
    pub surface_alt: Rgba,
    pub surface_hover: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub text_faint: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
    pub chart_cpu: Rgba,
    pub chart_memory: Rgba,
    pub chart_rx: Rgba,
    pub chart_tx: Rgba,
    pub chart_disk: Rgba,
    pub chart_gpu: Rgba,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            ui_font: SharedString::new_static("DejaVu Sans"),
            mono_font: SharedString::new_static("DejaVu Sans Mono"),
            bg: rgb(0x0d1117),
            surface: rgb(0x151b23),
            surface_alt: rgb(0x1c2430),
            surface_hover: rgb(0x222c3a),
            border: rgb(0x263140),
            border_strong: rgb(0x35455a),
            text: rgb(0xe8edf3),
            text_muted: rgb(0x98a6b8),
            text_faint: rgb(0x64748b),
            accent: rgb(0x63a9ff),
            accent_soft: rgb(0x1b2b42),
            success: rgb(0x53c98b),
            warning: rgb(0xe6b567),
            danger: rgb(0xf06a78),
            chart_cpu: rgb(0x63a9ff),
            chart_memory: rgb(0xb18cff),
            chart_rx: rgb(0x53c98b),
            chart_tx: rgb(0xe6b567),
            chart_disk: rgb(0xf0905a),
            chart_gpu: rgb(0x5fd3c4),
        }
    }

    pub fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            ui_font: SharedString::new_static("DejaVu Sans"),
            mono_font: SharedString::new_static("DejaVu Sans Mono"),
            bg: rgb(0xf4f6f9),
            surface: rgb(0xffffff),
            surface_alt: rgb(0xeef2f6),
            surface_hover: rgb(0xe6ecf3),
            border: rgb(0xdbe2ea),
            border_strong: rgb(0xc3cdd9),
            text: rgb(0x1a222c),
            text_muted: rgb(0x5b6877),
            text_faint: rgb(0x8494a6),
            accent: rgb(0x1f6feb),
            accent_soft: rgb(0xe3edfd),
            success: rgb(0x1f8a55),
            warning: rgb(0xa66a00),
            danger: rgb(0xc23b45),
            chart_cpu: rgb(0x1f6feb),
            chart_memory: rgb(0x7c4dcc),
            chart_rx: rgb(0x1f8a55),
            chart_tx: rgb(0xa66a00),
            chart_disk: rgb(0xc05c22),
            chart_gpu: rgb(0x0f7f74),
        }
    }

    pub fn resolved(theme: ResolvedTheme) -> Self {
        match theme {
            ResolvedTheme::Dark => Self::dark(),
            ResolvedTheme::Light => Self::light(),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.mode == ThemeMode::Dark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_differ_but_define_every_role() {
        let dark = Theme::dark();
        let light = Theme::light();
        assert!(dark.is_dark());
        assert!(!light.is_dark());
        assert_ne!(dark.bg, light.bg);
        assert_ne!(dark.text, light.text);
    }
}
