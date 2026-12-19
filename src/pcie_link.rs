//! PCIe link width/speed changes between inventory refreshes.
//!
//! A narrower or slower link is evidence, not proof of a fault: PCIe power
//! management may legitimately reduce link width or speed while idle.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::incident::{
    EventCategory, Evidence, EvidenceClass, IncidentEvent, IncidentSeverity, Provenance,
};
use crate::model::devices::PciDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PcieLinkChangeKind {
    Width,
    Speed,
}

impl PcieLinkChangeKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Width => "width",
            Self::Speed => "speed",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            Self::Width => "investigation.event.pcie_width",
            Self::Speed => "investigation.event.pcie_speed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcieLinkChange {
    pub address: String,
    pub kind: PcieLinkChangeKind,
    pub previous: Option<String>,
    pub current: Option<String>,
    /// Current value is below the device's reported maximum.
    pub degraded: bool,
}

impl PcieLinkChange {
    pub fn summary(&self) -> String {
        format!(
            "{} {}: {} -> {}{}",
            self.address,
            self.kind.slug(),
            self.previous.as_deref().unwrap_or("unavailable"),
            self.current.as_deref().unwrap_or("unavailable"),
            if self.degraded {
                " (below reported maximum)"
            } else {
                ""
            }
        )
    }

    pub fn severity(&self) -> IncidentSeverity {
        if self.degraded {
            IncidentSeverity::Warning
        } else {
            IncidentSeverity::Info
        }
    }

    pub fn to_incident_event(&self, at_ms: u64) -> IncidentEvent {
        IncidentEvent::new(
            at_ms,
            EventCategory::Hotplug,
            self.severity(),
            self.kind.title_key(),
            Provenance::live("inventory.pci"),
        )
        .with_component(format!("pci-{}", self.address))
        .with_summary(self.summary())
        .with_evidence(
            Evidence::new(
                EvidenceClass::HardwareReportedState,
                at_ms,
                format!("pci.link.{}", self.kind.slug()),
                self.summary(),
            )
            .with_metric(format!("pcie.{}.{}", self.address, self.kind.slug())),
        )
    }
}

fn link_width(width: Option<u32>) -> Option<String> {
    width.map(|width| format!("x{width}"))
}

fn link_speed(speed: Option<&str>) -> Option<String> {
    speed.map(|speed| speed.trim().to_string())
}

fn speed_number(speed: Option<&str>) -> Option<f64> {
    let text = speed?;
    text.split_whitespace().next()?.parse::<f64>().ok()
}

/// Compare devices present in both inventories by PCI address.
pub fn diff_pcie_links(previous: &[PciDevice], current: &[PciDevice]) -> Vec<PcieLinkChange> {
    let previous: BTreeMap<&str, &PciDevice> = previous
        .iter()
        .map(|device| (device.address.as_str(), device))
        .collect();
    let mut changes = Vec::new();
    for device in current {
        let Some(old) = previous.get(device.address.as_str()) else {
            continue;
        };
        if old.current_link_width != device.current_link_width {
            changes.push(PcieLinkChange {
                address: device.address.clone(),
                kind: PcieLinkChangeKind::Width,
                previous: link_width(old.current_link_width),
                current: link_width(device.current_link_width),
                degraded: device
                    .current_link_width
                    .zip(device.max_link_width)
                    .is_some_and(|(current, maximum)| current < maximum),
            });
        }
        if old.current_link_speed != device.current_link_speed {
            changes.push(PcieLinkChange {
                address: device.address.clone(),
                kind: PcieLinkChangeKind::Speed,
                previous: link_speed(old.current_link_speed.as_deref()),
                current: link_speed(device.current_link_speed.as_deref()),
                degraded: speed_number(device.current_link_speed.as_deref())
                    .zip(speed_number(device.max_link_speed.as_deref()))
                    .is_some_and(|(current, maximum)| current < maximum),
            });
        }
    }
    changes
}

/// Count current functions whose active link is below their reported maximum.
pub fn degraded_link_count(devices: &[PciDevice]) -> usize {
    devices
        .iter()
        .filter(|device| {
            device
                .current_link_width
                .zip(device.max_link_width)
                .is_some_and(|(current, maximum)| current < maximum)
                || speed_number(device.current_link_speed.as_deref())
                    .zip(speed_number(device.max_link_speed.as_deref()))
                    .is_some_and(|(current, maximum)| current < maximum)
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(
        address: &str,
        speed: Option<&str>,
        width: Option<u32>,
        max_width: Option<u32>,
    ) -> PciDevice {
        PciDevice {
            address: address.to_string(),
            current_link_speed: speed.map(str::to_string),
            max_link_speed: speed.map(str::to_string),
            current_link_width: width,
            max_link_width: max_width,
            ..PciDevice::default()
        }
    }

    #[test]
    fn unchanged_links_produce_no_events() {
        let inventory = vec![device(
            "0000:01:00.0",
            Some("16.0 GT/s PCIe"),
            Some(16),
            Some(16),
        )];
        assert!(diff_pcie_links(&inventory, &inventory).is_empty());
    }

    #[test]
    fn width_and_speed_changes_are_separate_and_degraded_is_explicit() {
        let previous = vec![device(
            "0000:01:00.0",
            Some("16.0 GT/s PCIe"),
            Some(16),
            Some(16),
        )];
        let mut current = vec![device(
            "0000:01:00.0",
            Some("8.0 GT/s PCIe"),
            Some(4),
            Some(16),
        )];
        current[0].max_link_speed = Some("16.0 GT/s PCIe".to_string());
        let changes = diff_pcie_links(&previous, &current);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].kind, PcieLinkChangeKind::Width);
        assert!(changes[0].degraded);
        assert_eq!(changes[1].kind, PcieLinkChangeKind::Speed);
        assert!(changes[1].degraded);
        assert_eq!(changes[0].severity(), IncidentSeverity::Warning);
    }

    #[test]
    fn link_downgrade_to_unknown_maximum_is_not_claimed_as_degraded() {
        let previous = vec![device(
            "0000:01:00.0",
            Some("16.0 GT/s PCIe"),
            Some(16),
            None,
        )];
        let current = vec![device("0000:01:00.0", Some("8.0 GT/s PCIe"), Some(8), None)];
        let changes = diff_pcie_links(&previous, &current);
        assert!(changes.iter().all(|change| !change.degraded));
        assert!(
            changes
                .iter()
                .all(|change| change.severity() == IncidentSeverity::Info)
        );
    }

    #[test]
    fn degraded_link_count_uses_reported_maximum() {
        let devices = vec![
            device("0000:01:00.0", Some("16.0 GT/s PCIe"), Some(4), Some(16)),
            device("0000:02:00.0", Some("8.0 GT/s PCIe"), Some(8), Some(8)),
        ];
        assert_eq!(degraded_link_count(&devices), 1);
    }

    #[test]
    fn conversion_is_evidence_without_a_fault_claim() {
        let change = PcieLinkChange {
            address: "0000:01:00.0".to_string(),
            kind: PcieLinkChangeKind::Width,
            previous: Some("x16".to_string()),
            current: Some("x4".to_string()),
            degraded: true,
        };
        let event = change.to_incident_event(42);
        assert_eq!(event.category, EventCategory::Hotplug);
        assert_eq!(event.component.as_deref(), Some("pci-0000:01:00.0"));
        assert_eq!(event.provenance.source, "inventory.pci");
        assert_eq!(
            event.evidence[0].class,
            EvidenceClass::HardwareReportedState
        );
        assert!(event.summary.contains("x16 -> x4"));
    }
}
