//! Deterministic network-interface state changes from inventory refreshes.
//!
//! Only kernel-reported link state, negotiated speed and MTU are compared. No
//! packet contents, addresses or external network activity are involved.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::incident::{
    EventCategory, Evidence, EvidenceClass, IncidentEvent, IncidentSeverity, Provenance,
};
use crate::model::snapshot::NetInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkStateChangeKind {
    Appeared,
    Disappeared,
    LinkState,
    Speed,
    Mtu,
}

impl NetworkStateChangeKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Appeared => "appeared",
            Self::Disappeared => "disappeared",
            Self::LinkState => "link_state",
            Self::Speed => "speed",
            Self::Mtu => "mtu",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            Self::Appeared => "investigation.event.network_appeared",
            Self::Disappeared => "investigation.event.network_disappeared",
            Self::LinkState => "investigation.event.network_link",
            Self::Speed => "investigation.event.network_speed",
            Self::Mtu => "investigation.event.network_mtu",
        }
    }

    pub fn severity(self) -> IncidentSeverity {
        match self {
            Self::Disappeared | Self::LinkState => IncidentSeverity::Warning,
            Self::Appeared | Self::Speed | Self::Mtu => IncidentSeverity::Info,
        }
    }
}

/// One observed change. `previous`/`current` contain the kind-specific value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStateChange {
    pub interface: String,
    pub kind: NetworkStateChangeKind,
    pub previous: Option<String>,
    pub current: Option<String>,
    pub virtual_interface: bool,
}

impl NetworkStateChange {
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "{}: {} -> {}",
            self.interface,
            self.previous.as_deref().unwrap_or("none"),
            self.current.as_deref().unwrap_or("none")
        );
        if self.virtual_interface {
            summary.push_str(" (virtual)");
        }
        summary
    }

    /// Convert to the unified incident timeline without upgrading a state
    /// change into a diagnosis.
    pub fn to_incident_event(&self, at_ms: u64) -> IncidentEvent {
        IncidentEvent::new(
            at_ms,
            EventCategory::Network,
            self.kind.severity(),
            self.kind.title_key(),
            Provenance::live("inventory.network"),
        )
        .with_component(format!("net-{}", self.interface))
        .with_summary(self.summary())
        .with_evidence(
            Evidence::new(
                EvidenceClass::HardwareReportedState,
                at_ms,
                format!("inventory.network.{}", self.kind.slug()),
                self.summary(),
            )
            .with_metric(format!("network.{}.{}", self.interface, self.kind.slug())),
        )
    }
}

fn state_text(state: Option<&str>) -> Option<String> {
    Some(state.unwrap_or("unknown").to_string())
}

fn speed_text(speed: Option<u64>) -> Option<String> {
    speed.map(|speed| format!("{speed} Mbit/s"))
}

fn mtu_text(mtu: Option<u64>) -> Option<String> {
    mtu.map(|mtu| format!("{mtu} bytes"))
}

/// Compare two interface inventories. Output is sorted by interface name and
/// then by the fixed change-kind order.
pub fn diff_network_interfaces(
    previous: &[NetInfo],
    current: &[NetInfo],
) -> Vec<NetworkStateChange> {
    let previous_by_name: BTreeMap<&str, &NetInfo> = previous
        .iter()
        .map(|interface| (interface.name.as_str(), interface))
        .collect();
    let current_by_name: BTreeMap<&str, &NetInfo> = current
        .iter()
        .map(|interface| (interface.name.as_str(), interface))
        .collect();
    let names: BTreeSet<&str> = previous_by_name
        .keys()
        .chain(current_by_name.keys())
        .copied()
        .collect();
    let mut changes = Vec::new();
    for name in names {
        match (previous_by_name.get(name), current_by_name.get(name)) {
            (Some(old), None) => changes.push(NetworkStateChange {
                interface: name.to_string(),
                kind: NetworkStateChangeKind::Disappeared,
                previous: state_text(old.operational_state.as_deref()),
                current: None,
                virtual_interface: old.virtual_interface,
            }),
            (None, Some(new)) => changes.push(NetworkStateChange {
                interface: name.to_string(),
                kind: NetworkStateChangeKind::Appeared,
                previous: None,
                current: state_text(new.operational_state.as_deref()),
                virtual_interface: new.virtual_interface,
            }),
            (Some(old), Some(new)) => {
                if old.operational_state != new.operational_state {
                    changes.push(NetworkStateChange {
                        interface: name.to_string(),
                        kind: NetworkStateChangeKind::LinkState,
                        previous: state_text(old.operational_state.as_deref()),
                        current: state_text(new.operational_state.as_deref()),
                        virtual_interface: new.virtual_interface,
                    });
                }
                if old.speed_mbps != new.speed_mbps {
                    changes.push(NetworkStateChange {
                        interface: name.to_string(),
                        kind: NetworkStateChangeKind::Speed,
                        previous: speed_text(old.speed_mbps),
                        current: speed_text(new.speed_mbps),
                        virtual_interface: new.virtual_interface,
                    });
                }
                if old.mtu != new.mtu {
                    changes.push(NetworkStateChange {
                        interface: name.to_string(),
                        kind: NetworkStateChangeKind::Mtu,
                        previous: mtu_text(old.mtu),
                        current: mtu_text(new.mtu),
                        virtual_interface: new.virtual_interface,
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

    fn interface(name: &str, state: Option<&str>, speed: Option<u64>, mtu: Option<u64>) -> NetInfo {
        NetInfo {
            name: name.to_string(),
            kind: "ethernet".to_string(),
            virtual_interface: false,
            operational_state: state.map(str::to_string),
            speed_mbps: speed,
            mtu,
        }
    }

    #[test]
    fn identical_inventories_produce_no_events() {
        let inventory = vec![interface("eth0", Some("up"), Some(1000), Some(1500))];
        assert!(diff_network_interfaces(&inventory, &inventory).is_empty());
    }

    #[test]
    fn appearance_and_disappearance_are_explicit() {
        let previous = vec![interface("eth0", Some("up"), Some(1000), Some(1500))];
        let current = vec![interface("wlan0", Some("down"), None, Some(1500))];
        let changes = diff_network_interfaces(&previous, &current);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].interface, "eth0");
        assert_eq!(changes[0].kind, NetworkStateChangeKind::Disappeared);
        assert_eq!(changes[0].previous.as_deref(), Some("up"));
        assert_eq!(changes[1].interface, "wlan0");
        assert_eq!(changes[1].kind, NetworkStateChangeKind::Appeared);
        assert_eq!(changes[1].current.as_deref(), Some("down"));
    }

    #[test]
    fn link_speed_and_mtu_changes_are_separate() {
        let previous = vec![interface("eth0", Some("up"), Some(1000), Some(1500))];
        let current = vec![interface("eth0", Some("down"), Some(100), Some(9000))];
        let changes = diff_network_interfaces(&previous, &current);
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0].kind, NetworkStateChangeKind::LinkState);
        assert_eq!(changes[1].kind, NetworkStateChangeKind::Speed);
        assert_eq!(changes[2].kind, NetworkStateChangeKind::Mtu);
        assert_eq!(changes[1].current.as_deref(), Some("100 Mbit/s"));
        assert_eq!(changes[2].current.as_deref(), Some("9000 bytes"));
    }

    #[test]
    fn ordering_is_deterministic() {
        let previous = vec![
            interface("wlan0", Some("up"), Some(100), Some(1500)),
            interface("eth0", Some("up"), Some(1000), Some(1500)),
        ];
        let current = vec![
            interface("eth0", Some("down"), Some(1000), Some(1500)),
            interface("wlan0", Some("up"), Some(100), Some(1400)),
        ];
        let first = diff_network_interfaces(&previous, &current);
        let second = diff_network_interfaces(&previous, &current);
        assert_eq!(first, second);
        assert_eq!(first[0].interface, "eth0");
        assert_eq!(first[1].interface, "wlan0");
    }

    #[test]
    fn conversion_preserves_provenance_and_does_not_claim_a_diagnosis() {
        let change = NetworkStateChange {
            interface: "eth0".to_string(),
            kind: NetworkStateChangeKind::LinkState,
            previous: Some("up".to_string()),
            current: Some("down".to_string()),
            virtual_interface: false,
        };
        let event = change.to_incident_event(42);
        assert_eq!(event.category, EventCategory::Network);
        assert_eq!(event.severity, IncidentSeverity::Warning);
        assert_eq!(event.component.as_deref(), Some("net-eth0"));
        assert_eq!(event.provenance.source, "inventory.network");
        assert_eq!(
            event.evidence[0].class,
            EvidenceClass::HardwareReportedState
        );
        assert_eq!(
            event.evidence[0].metric.as_deref(),
            Some("network.eth0.link_state")
        );
        assert!(event.summary.contains("up -> down"));
    }
}
