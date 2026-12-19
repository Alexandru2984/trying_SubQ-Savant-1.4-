//! Deterministic battery charge/discharge state changes.
//!
//! State transitions are derived only from power-supply fields. A simultaneous
//! AC transition is marked as temporal context, never as the cause of a health
//! change.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::incident::{
    EventCategory, Evidence, EvidenceClass, IncidentEvent, IncidentSeverity, Provenance,
};
use crate::model::snapshot::BatterySample;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl BatteryChargeState {
    pub fn from_status(status: &str) -> Self {
        match status.trim().to_ascii_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Charging => "charging",
            Self::Discharging => "discharging",
            Self::Full => "full",
            Self::NotCharging => "not_charging",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatterySnapshot {
    pub name: String,
    pub state: BatteryChargeState,
    pub capacity_percent: Option<f64>,
    pub power_w: Option<f64>,
    pub ac_online: Option<bool>,
    pub chemistry: Option<String>,
}

pub fn battery_snapshots(batteries: &[BatterySample]) -> Vec<BatterySnapshot> {
    let mut snapshots: Vec<BatterySnapshot> = batteries
        .iter()
        .map(|battery| BatterySnapshot {
            name: battery.name.clone(),
            state: BatteryChargeState::from_status(&battery.status),
            capacity_percent: battery.capacity_percent,
            power_w: battery.power_w,
            ac_online: battery.ac_online,
            chemistry: battery.chemistry.clone(),
        })
        .collect();
    snapshots.sort_by(|left, right| left.name.cmp(&right.name));
    snapshots
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryChangeKind {
    Appeared,
    Disappeared,
    ChargeState,
    AcState,
}

impl BatteryChangeKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Appeared => "appeared",
            Self::Disappeared => "disappeared",
            Self::ChargeState => "charge_state",
            Self::AcState => "ac_state",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            Self::Appeared => "investigation.event.battery_appeared",
            Self::Disappeared => "investigation.event.battery_disappeared",
            Self::ChargeState => "investigation.event.battery_state",
            Self::AcState => "investigation.event.battery_ac",
        }
    }

    pub fn severity(self) -> IncidentSeverity {
        match self {
            Self::Disappeared => IncidentSeverity::Warning,
            Self::Appeared | Self::ChargeState | Self::AcState => IncidentSeverity::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryStateChange {
    pub name: String,
    pub kind: BatteryChangeKind,
    pub previous: Option<String>,
    pub current: Option<String>,
    pub state: BatteryChargeState,
    pub capacity_percent: Option<f64>,
    pub power_w: Option<f64>,
    pub ac_online: Option<bool>,
    /// AC state changed in the same inventory step as the charge state.
    pub ac_transition: bool,
}

impl BatteryStateChange {
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "{}: {} -> {} · {} · {} · AC {}",
            self.name,
            self.previous.as_deref().unwrap_or("none"),
            self.current.as_deref().unwrap_or("none"),
            self.capacity_percent
                .map(|value| format!("{value:.1} %"))
                .unwrap_or_else(|| "capacity unavailable".to_string()),
            self.power_w
                .map(|value| format!("{value:.2} W"))
                .unwrap_or_else(|| "power unavailable".to_string()),
            self.ac_online
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unavailable".to_string())
        );
        if self.ac_transition {
            summary.push_str(" · simultaneous AC transition");
        }
        summary
    }

    pub fn to_incident_event(&self, at_ms: u64) -> IncidentEvent {
        IncidentEvent::new(
            at_ms,
            EventCategory::Battery,
            self.kind.severity(),
            self.kind.title_key(),
            Provenance::live("power_supply"),
        )
        .with_component(format!("battery-{}", self.name))
        .with_summary(self.summary())
        .with_evidence(
            Evidence::new(
                EvidenceClass::HardwareReportedState,
                at_ms,
                format!("power_supply.{}", self.kind.slug()),
                self.summary(),
            )
            .with_metric(format!("battery.{}.{}", self.name, self.kind.slug()))
            .with_value(self.power_w, Some("W")),
        )
    }
}

fn state_text(state: BatteryChargeState) -> String {
    state.slug().to_string()
}

/// Compare battery inventories. Capacity drift alone is intentionally not an
/// event; charge state, AC state and device presence are.
pub fn diff_batteries(
    previous: &[BatterySample],
    current: &[BatterySample],
) -> Vec<BatteryStateChange> {
    let previous = battery_snapshots(previous);
    let current = battery_snapshots(current);
    let previous_by_name: BTreeMap<&str, &BatterySnapshot> = previous
        .iter()
        .map(|battery| (battery.name.as_str(), battery))
        .collect();
    let current_by_name: BTreeMap<&str, &BatterySnapshot> = current
        .iter()
        .map(|battery| (battery.name.as_str(), battery))
        .collect();
    let names: BTreeSet<&str> = previous_by_name
        .keys()
        .chain(current_by_name.keys())
        .copied()
        .collect();
    let mut changes = Vec::new();
    for name in names {
        match (previous_by_name.get(name), current_by_name.get(name)) {
            (Some(old), None) => changes.push(BatteryStateChange {
                name: name.to_string(),
                kind: BatteryChangeKind::Disappeared,
                previous: Some(state_text(old.state)),
                current: None,
                state: old.state,
                capacity_percent: old.capacity_percent,
                power_w: old.power_w,
                ac_online: old.ac_online,
                ac_transition: false,
            }),
            (None, Some(new)) => changes.push(BatteryStateChange {
                name: name.to_string(),
                kind: BatteryChangeKind::Appeared,
                previous: None,
                current: Some(state_text(new.state)),
                state: new.state,
                capacity_percent: new.capacity_percent,
                power_w: new.power_w,
                ac_online: new.ac_online,
                ac_transition: false,
            }),
            (Some(old), Some(new)) => {
                let ac_transition = old.ac_online != new.ac_online;
                if old.state != new.state {
                    changes.push(BatteryStateChange {
                        name: name.to_string(),
                        kind: BatteryChangeKind::ChargeState,
                        previous: Some(state_text(old.state)),
                        current: Some(state_text(new.state)),
                        state: new.state,
                        capacity_percent: new.capacity_percent,
                        power_w: new.power_w,
                        ac_online: new.ac_online,
                        ac_transition,
                    });
                }
                if ac_transition {
                    changes.push(BatteryStateChange {
                        name: name.to_string(),
                        kind: BatteryChangeKind::AcState,
                        previous: old.ac_online.map(|value| value.to_string()),
                        current: new.ac_online.map(|value| value.to_string()),
                        state: new.state,
                        capacity_percent: new.capacity_percent,
                        power_w: new.power_w,
                        ac_online: new.ac_online,
                        ac_transition: false,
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

    fn battery(name: &str, status: &str, capacity: f64, ac: Option<bool>) -> BatterySample {
        BatterySample {
            name: name.to_string(),
            status: status.to_string(),
            capacity_percent: Some(capacity),
            power_w: Some(12.0),
            ac_online: ac,
            chemistry: Some("Li-ion".to_string()),
            ..BatterySample::default()
        }
    }

    #[test]
    fn status_strings_are_normalized() {
        assert_eq!(
            BatteryChargeState::from_status("Discharging"),
            BatteryChargeState::Discharging
        );
        assert_eq!(
            BatteryChargeState::from_status("Not charging"),
            BatteryChargeState::NotCharging
        );
        assert_eq!(
            BatteryChargeState::from_status("unexpected"),
            BatteryChargeState::Unknown
        );
    }

    #[test]
    fn identical_inventories_produce_no_changes() {
        let batteries = vec![battery("BAT0", "Discharging", 70.0, Some(false))];
        assert!(diff_batteries(&batteries, &batteries).is_empty());
    }

    #[test]
    fn charge_and_ac_transitions_are_reported_together() {
        let previous = vec![battery("BAT0", "Charging", 50.0, Some(true))];
        let current = vec![battery("BAT0", "Discharging", 51.0, Some(false))];
        let changes = diff_batteries(&previous, &current);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].kind, BatteryChangeKind::ChargeState);
        assert!(changes[0].ac_transition);
        assert!(changes[0].summary().contains("simultaneous AC transition"));
        assert_eq!(changes[1].kind, BatteryChangeKind::AcState);
    }

    #[test]
    fn capacity_drift_alone_is_not_an_event() {
        let previous = vec![battery("BAT0", "Discharging", 70.0, Some(false))];
        let current = vec![battery("BAT0", "Discharging", 69.0, Some(false))];
        assert!(diff_batteries(&previous, &current).is_empty());
    }

    #[test]
    fn appearance_and_disappearance_are_explicit() {
        let previous = vec![battery("BAT0", "Full", 100.0, Some(true))];
        let current = vec![battery("BAT1", "Charging", 20.0, Some(true))];
        let changes = diff_batteries(&previous, &current);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].kind, BatteryChangeKind::Disappeared);
        assert_eq!(changes[1].kind, BatteryChangeKind::Appeared);
    }

    #[test]
    fn ordering_is_deterministic() {
        let previous = vec![
            battery("BAT1", "Charging", 20.0, Some(true)),
            battery("BAT0", "Charging", 30.0, Some(true)),
        ];
        let current = vec![
            battery("BAT0", "Discharging", 29.0, Some(false)),
            battery("BAT1", "Discharging", 19.0, Some(false)),
        ];
        let first = diff_batteries(&previous, &current);
        let second = diff_batteries(&previous, &current);
        assert_eq!(first, second);
        assert_eq!(first[0].name, "BAT0");
        assert_eq!(first[2].name, "BAT1");
    }

    #[test]
    fn conversion_keeps_power_context_without_a_causal_claim() {
        let change = BatteryStateChange {
            name: "BAT0".to_string(),
            kind: BatteryChangeKind::ChargeState,
            previous: Some("charging".to_string()),
            current: Some("discharging".to_string()),
            state: BatteryChargeState::Discharging,
            capacity_percent: Some(50.0),
            power_w: Some(12.0),
            ac_online: Some(false),
            ac_transition: true,
        };
        let event = change.to_incident_event(42);
        assert_eq!(event.category, EventCategory::Battery);
        assert_eq!(event.component.as_deref(), Some("battery-BAT0"));
        assert_eq!(event.provenance.source, "power_supply");
        assert_eq!(
            event.evidence[0].class,
            EvidenceClass::HardwareReportedState
        );
        assert!(event.summary.contains("AC false"));
        assert!(event.summary.contains("simultaneous AC transition"));
    }
}
