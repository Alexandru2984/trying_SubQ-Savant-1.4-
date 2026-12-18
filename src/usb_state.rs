//! Deterministic USB connection and property changes.
//!
//! Only kernel-reported inventory fields are compared. No USB traffic is
//! captured and no external device is accessed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::incident::{
    EventCategory, Evidence, EvidenceClass, IncidentEvent, IncidentSeverity, Provenance,
};
use crate::model::devices::UsbDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbStateChangeKind {
    Appeared,
    Disappeared,
    SpeedChanged,
    DriverChanged,
}

impl UsbStateChangeKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Appeared => "appeared",
            Self::Disappeared => "disappeared",
            Self::SpeedChanged => "speed",
            Self::DriverChanged => "driver",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            Self::Appeared => "investigation.event.usb_appeared",
            Self::Disappeared => "investigation.event.usb_disappeared",
            Self::SpeedChanged => "investigation.event.usb_speed",
            Self::DriverChanged => "investigation.event.usb_driver",
        }
    }

    pub fn severity(self) -> IncidentSeverity {
        match self {
            Self::Disappeared => IncidentSeverity::Warning,
            Self::Appeared | Self::SpeedChanged | Self::DriverChanged => IncidentSeverity::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbStateChange {
    pub topology: String,
    pub kind: UsbStateChangeKind,
    pub previous: Option<String>,
    pub current: Option<String>,
    pub is_hub: bool,
}

impl UsbStateChange {
    pub fn summary(&self) -> String {
        format!(
            "{}: {} -> {}{}",
            self.topology,
            self.previous.as_deref().unwrap_or("none"),
            self.current.as_deref().unwrap_or("none"),
            if self.is_hub { " (hub)" } else { "" }
        )
    }

    pub fn to_incident_event(&self, at_ms: u64) -> IncidentEvent {
        IncidentEvent::new(
            at_ms,
            EventCategory::Hotplug,
            self.kind.severity(),
            self.kind.title_key(),
            Provenance::live("inventory.usb"),
        )
        .with_component(format!("usb-{}", self.topology))
        .with_summary(self.summary())
        .with_evidence(
            Evidence::new(
                EvidenceClass::HardwareReportedState,
                at_ms,
                format!("inventory.usb.{}", self.kind.slug()),
                self.summary(),
            )
            .with_metric(format!("usb.{}.{}", self.topology, self.kind.slug())),
        )
    }
}

fn speed(value: Option<f64>) -> Option<String> {
    value.map(|speed| format!("{speed} Mbit/s"))
}

/// Compare USB inventories by topology name. Output is deterministic.
pub fn diff_usb_devices(previous: &[UsbDevice], current: &[UsbDevice]) -> Vec<UsbStateChange> {
    let previous_by_name: BTreeMap<&str, &UsbDevice> = previous
        .iter()
        .map(|device| (device.topology.as_str(), device))
        .collect();
    let current_by_name: BTreeMap<&str, &UsbDevice> = current
        .iter()
        .map(|device| (device.topology.as_str(), device))
        .collect();
    let names: BTreeSet<&str> = previous_by_name
        .keys()
        .chain(current_by_name.keys())
        .copied()
        .collect();
    let mut changes = Vec::new();
    for name in names {
        match (previous_by_name.get(name), current_by_name.get(name)) {
            (Some(old), None) => changes.push(UsbStateChange {
                topology: name.to_string(),
                kind: UsbStateChangeKind::Disappeared,
                previous: Some(if old.is_hub {
                    "hub".to_string()
                } else {
                    "device".to_string()
                }),
                current: None,
                is_hub: old.is_hub,
            }),
            (None, Some(new)) => changes.push(UsbStateChange {
                topology: name.to_string(),
                kind: UsbStateChangeKind::Appeared,
                previous: None,
                current: Some(if new.is_hub {
                    "hub".to_string()
                } else {
                    "device".to_string()
                }),
                is_hub: new.is_hub,
            }),
            (Some(old), Some(new)) => {
                if old.speed_mbps != new.speed_mbps {
                    changes.push(UsbStateChange {
                        topology: name.to_string(),
                        kind: UsbStateChangeKind::SpeedChanged,
                        previous: speed(old.speed_mbps),
                        current: speed(new.speed_mbps),
                        is_hub: new.is_hub,
                    });
                }
                if old.driver != new.driver {
                    changes.push(UsbStateChange {
                        topology: name.to_string(),
                        kind: UsbStateChangeKind::DriverChanged,
                        previous: old.driver.clone(),
                        current: new.driver.clone(),
                        is_hub: new.is_hub,
                    });
                }
            }
            (None, None) => {}
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(
        topology: &str,
        parent: Option<&str>,
        speed: Option<f64>,
        driver: Option<&str>,
        is_hub: bool,
    ) -> UsbDevice {
        UsbDevice {
            topology: topology.to_string(),
            parent: parent.map(str::to_string),
            speed_mbps: speed,
            driver: driver.map(str::to_string),
            is_hub,
            ..UsbDevice::default()
        }
    }

    #[test]
    fn identical_inventories_produce_no_changes() {
        let inventory = vec![device(
            "1-1",
            Some("usb1"),
            Some(480.0),
            Some("usbhid"),
            false,
        )];
        assert!(diff_usb_devices(&inventory, &inventory).is_empty());
    }

    #[test]
    fn appearance_and_disappearance_are_explicit() {
        let previous = vec![device(
            "1-1",
            Some("usb1"),
            Some(480.0),
            Some("usbhid"),
            false,
        )];
        let current = vec![device(
            "1-2",
            Some("usb1"),
            Some(5000.0),
            Some("usb-storage"),
            false,
        )];
        let changes = diff_usb_devices(&previous, &current);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].topology, "1-1");
        assert_eq!(changes[0].kind, UsbStateChangeKind::Disappeared);
        assert_eq!(changes[1].topology, "1-2");
        assert_eq!(changes[1].kind, UsbStateChangeKind::Appeared);
    }

    #[test]
    fn speed_and_driver_changes_are_separate() {
        let previous = vec![device(
            "1-1",
            Some("usb1"),
            Some(480.0),
            Some("usbhid"),
            false,
        )];
        let current = vec![device(
            "1-1",
            Some("usb1"),
            Some(5000.0),
            Some("usb-storage"),
            false,
        )];
        let changes = diff_usb_devices(&previous, &current);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].kind, UsbStateChangeKind::SpeedChanged);
        assert_eq!(changes[0].current.as_deref(), Some("5000 Mbit/s"));
        assert_eq!(changes[1].kind, UsbStateChangeKind::DriverChanged);
    }

    #[test]
    fn ordering_is_deterministic() {
        let previous = vec![
            device("2-1", Some("usb2"), Some(480.0), Some("usbhid"), false),
            device("1-1", Some("usb1"), Some(480.0), Some("usbhid"), false),
        ];
        let current = vec![
            device("1-1", Some("usb1"), Some(5000.0), Some("usbhid"), false),
            device("2-1", Some("usb2"), Some(5000.0), Some("usbhid"), false),
        ];
        let first = diff_usb_devices(&previous, &current);
        let second = diff_usb_devices(&previous, &current);
        assert_eq!(first, second);
        assert_eq!(first[0].topology, "1-1");
        assert_eq!(first[1].topology, "2-1");
    }

    #[test]
    fn conversion_is_hardware_reported_and_not_a_diagnosis() {
        let change = UsbStateChange {
            topology: "1-1".to_string(),
            kind: UsbStateChangeKind::Disappeared,
            previous: Some("device".to_string()),
            current: None,
            is_hub: false,
        };
        let event = change.to_incident_event(42);
        assert_eq!(event.category, EventCategory::Hotplug);
        assert_eq!(event.severity, IncidentSeverity::Warning);
        assert_eq!(event.component.as_deref(), Some("usb-1-1"));
        assert_eq!(event.provenance.source, "inventory.usb");
        assert_eq!(
            event.evidence[0].class,
            EvidenceClass::HardwareReportedState
        );
        assert_eq!(
            event.evidence[0].metric.as_deref(),
            Some("usb.1-1.disappeared")
        );
    }
}
