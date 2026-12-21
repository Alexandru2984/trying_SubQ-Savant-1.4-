//! Embedded SVG assets. Icons are original line drawings, 24x24, tinted by
//! the element text color so both themes work without duplicate assets.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

pub struct Assets;

const ICON_FILES: &[&str] = &[
    "benchmarks.svg",
    "diagnostics.svg",
    "fleet.svg",
    "firmware.svg",
    "graphics.svg",
    "history.svg",
    "investigation.svg",
    "memory.svg",
    "motherboard.svg",
    "network.svg",
    "overview.svg",
    "power.svg",
    "processes.svg",
    "profiles.svg",
    "trends.svg",
    "comparison.svg",
    "processor.svg",
    "reports.svg",
    "sensors.svg",
    "settings.svg",
    "storage.svg",
    "system.svg",
    "topology.svg",
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes: Option<&'static [u8]> = match path {
            "icons/benchmarks.svg" => Some(include_bytes!("../../assets/icons/benchmarks.svg")),
            "icons/diagnostics.svg" => Some(include_bytes!("../../assets/icons/diagnostics.svg")),
            "icons/fleet.svg" => Some(include_bytes!("../../assets/icons/fleet.svg")),
            "icons/firmware.svg" => Some(include_bytes!("../../assets/icons/firmware.svg")),
            "icons/graphics.svg" => Some(include_bytes!("../../assets/icons/graphics.svg")),
            "icons/history.svg" => Some(include_bytes!("../../assets/icons/history.svg")),
            "icons/investigation.svg" => {
                Some(include_bytes!("../../assets/icons/investigation.svg"))
            }
            "icons/memory.svg" => Some(include_bytes!("../../assets/icons/memory.svg")),
            "icons/motherboard.svg" => Some(include_bytes!("../../assets/icons/motherboard.svg")),
            "icons/network.svg" => Some(include_bytes!("../../assets/icons/network.svg")),
            "icons/overview.svg" => Some(include_bytes!("../../assets/icons/overview.svg")),
            "icons/power.svg" => Some(include_bytes!("../../assets/icons/power.svg")),
            "icons/processes.svg" => Some(include_bytes!("../../assets/icons/processes.svg")),
            "icons/profiles.svg" => Some(include_bytes!("../../assets/icons/profiles.svg")),
            "icons/trends.svg" => Some(include_bytes!("../../assets/icons/trends.svg")),
            "icons/comparison.svg" => Some(include_bytes!("../../assets/icons/comparison.svg")),
            "icons/processor.svg" => Some(include_bytes!("../../assets/icons/processor.svg")),
            "icons/reports.svg" => Some(include_bytes!("../../assets/icons/reports.svg")),
            "icons/sensors.svg" => Some(include_bytes!("../../assets/icons/sensors.svg")),
            "icons/settings.svg" => Some(include_bytes!("../../assets/icons/settings.svg")),
            "icons/storage.svg" => Some(include_bytes!("../../assets/icons/storage.svg")),
            "icons/system.svg" => Some(include_bytes!("../../assets/icons/system.svg")),
            "icons/topology.svg" => Some(include_bytes!("../../assets/icons/topology.svg")),
            _ => None,
        };
        Ok(bytes.map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        if path == "icons" {
            Ok(ICON_FILES
                .iter()
                .map(|name| SharedString::from(format!("icons/{name}")))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hardwarescope::ui_state::Page;

    #[test]
    fn every_navigation_icon_is_embedded_and_valid() {
        for page in Page::ALL {
            let path = page.icon();
            let bytes = Assets
                .load(path)
                .unwrap()
                .unwrap_or_else(|| panic!("missing {path}"));
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.starts_with("<svg"), "{path} is not an SVG");
            assert!(
                text.contains("viewBox=\"0 0 24 24\""),
                "{path} has no consistent viewBox"
            );
        }
        assert!(Assets.load("icons/does-not-exist.svg").unwrap().is_none());
        assert_eq!(Assets.list("icons").unwrap().len(), ICON_FILES.len());
        assert!(Assets.list("other").unwrap().is_empty());
    }
}
