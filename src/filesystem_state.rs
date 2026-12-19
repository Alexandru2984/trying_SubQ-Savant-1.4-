//! Filesystem capacity and mount-state changes from block-device inventory.
//!
//! Capacity is filesystem statistics reported by the operating system. The
//! thresholds below are screening heuristics, not hardware limits. Mount paths
//! are redacted in displayed text and hashed for stable component identity.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::incident::{
    EventCategory, Evidence, EvidenceClass, IncidentEvent, IncidentSeverity, Provenance,
};
use crate::model::snapshot::{DiskInfo, FilesystemInfo};
use crate::report::redact_path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemState {
    Healthy,
    Unknown,
    Attention,
    Degraded,
    Critical,
}

impl FilesystemState {
    pub fn from_capacity(total: Option<u64>, available: Option<u64>) -> Self {
        let (Some(total), Some(available)) = (total, available) else {
            return Self::Unknown;
        };
        if total == 0 {
            return Self::Unknown;
        }
        let used_percent = total.saturating_sub(available.min(total)) as f64 / total as f64 * 100.0;
        if used_percent >= 97.0 {
            Self::Critical
        } else if used_percent >= 90.0 {
            Self::Degraded
        } else if used_percent >= 80.0 {
            Self::Attention
        } else {
            Self::Healthy
        }
    }

    pub fn from_inodes(total: Option<u64>, free: Option<u64>) -> Self {
        let (Some(total), Some(free)) = (total, free) else {
            return Self::Unknown;
        };
        if total == 0 {
            return Self::Unknown;
        }
        let used_percent = total.saturating_sub(free.min(total)) as f64 / total as f64 * 100.0;
        if used_percent >= 97.0 {
            Self::Critical
        } else if used_percent >= 90.0 {
            Self::Degraded
        } else if used_percent >= 80.0 {
            Self::Attention
        } else {
            Self::Healthy
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Healthy => "health.healthy",
            Self::Unknown => "health.unknown",
            Self::Attention => "health.attention",
            Self::Degraded => "health.degraded",
            Self::Critical => "health.critical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilesystemSnapshot {
    pub mount_point: String,
    pub filesystem_type: Option<String>,
    pub disk: String,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub inodes_total: Option<u64>,
    pub inodes_free: Option<u64>,
    pub used_percent: Option<f64>,
    pub inode_used_percent: Option<f64>,
    pub state: FilesystemState,
}

impl FilesystemSnapshot {
    fn from_filesystem(disk: &str, filesystem: &FilesystemInfo) -> Self {
        let used_percent = match (filesystem.total_bytes, filesystem.available_bytes) {
            (Some(total), Some(available)) if total > 0 => {
                Some(total.saturating_sub(available.min(total)) as f64 / total as f64 * 100.0)
            }
            _ => None,
        };
        let inode_used_percent = match (filesystem.inodes_total, filesystem.inodes_free) {
            (Some(total), Some(free)) if total > 0 => {
                Some(total.saturating_sub(free.min(total)) as f64 / total as f64 * 100.0)
            }
            _ => None,
        };
        Self {
            mount_point: filesystem.mount_point.clone(),
            filesystem_type: filesystem.fs_type.clone(),
            disk: disk.to_string(),
            total_bytes: filesystem.total_bytes,
            available_bytes: filesystem.available_bytes,
            inodes_total: filesystem.inodes_total,
            inodes_free: filesystem.inodes_free,
            used_percent,
            inode_used_percent,
            state: FilesystemState::from_capacity(
                filesystem.total_bytes,
                filesystem.available_bytes,
            )
            .max(FilesystemState::from_inodes(
                filesystem.inodes_total,
                filesystem.inodes_free,
            )),
        }
    }

    pub fn display_mount(&self) -> String {
        redact_path(&self.mount_point)
    }

    pub fn summary(&self) -> String {
        format!(
            "{} ({}) {}{}",
            self.display_mount(),
            self.filesystem_type.as_deref().unwrap_or("unknown fs"),
            self.used_percent
                .map(|percent| format!("{percent:.1} % used"))
                .unwrap_or_else(|| "capacity unavailable".to_string()),
            self.inode_used_percent
                .map(|percent| format!(", inodes {percent:.1} %"))
                .unwrap_or_default()
        )
    }
}

/// One filesystem per mount point. Duplicate mount entries are not summed; the
/// first deterministic inventory row is retained.
pub fn filesystem_snapshots(disks: &[DiskInfo]) -> Vec<FilesystemSnapshot> {
    let mut by_mount: BTreeMap<String, FilesystemSnapshot> = BTreeMap::new();
    let mut ordered: Vec<&DiskInfo> = disks.iter().collect();
    ordered.sort_by(|left, right| left.name.cmp(&right.name));
    for disk in ordered {
        for filesystem in &disk.filesystems {
            by_mount
                .entry(filesystem.mount_point.clone())
                .or_insert_with(|| FilesystemSnapshot::from_filesystem(&disk.name, filesystem));
        }
    }
    by_mount.into_values().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemChangeKind {
    Appeared,
    Disappeared,
    CapacityState,
    FilesystemType,
}

impl FilesystemChangeKind {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Appeared => "appeared",
            Self::Disappeared => "disappeared",
            Self::CapacityState => "capacity_state",
            Self::FilesystemType => "filesystem_type",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            Self::Appeared => "investigation.event.filesystem_appeared",
            Self::Disappeared => "investigation.event.filesystem_disappeared",
            Self::CapacityState => "investigation.event.filesystem_capacity",
            Self::FilesystemType => "investigation.event.filesystem_type",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilesystemStateChange {
    pub mount_point: String,
    pub kind: FilesystemChangeKind,
    pub previous: Option<String>,
    pub current: Option<String>,
    pub previous_state: Option<FilesystemState>,
    pub current_state: Option<FilesystemState>,
}

impl FilesystemStateChange {
    pub fn severity(&self) -> IncidentSeverity {
        match self.kind {
            FilesystemChangeKind::Appeared => IncidentSeverity::Info,
            FilesystemChangeKind::Disappeared | FilesystemChangeKind::FilesystemType => {
                IncidentSeverity::Warning
            }
            FilesystemChangeKind::CapacityState => {
                let previous = self.previous_state.unwrap_or(FilesystemState::Unknown);
                let current = self.current_state.unwrap_or(FilesystemState::Unknown);
                if current > previous {
                    IncidentSeverity::Warning
                } else {
                    IncidentSeverity::Info
                }
            }
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "{}: {} -> {}",
            redact_path(&self.mount_point),
            self.previous.as_deref().unwrap_or("none"),
            self.current.as_deref().unwrap_or("none")
        )
    }

    pub fn to_incident_event(&self, at_ms: u64) -> IncidentEvent {
        let class = match self.kind {
            FilesystemChangeKind::CapacityState => EvidenceClass::MeasuredObservation,
            FilesystemChangeKind::Appeared
            | FilesystemChangeKind::Disappeared
            | FilesystemChangeKind::FilesystemType => EvidenceClass::HardwareReportedState,
        };
        IncidentEvent::new(
            at_ms,
            EventCategory::Storage,
            self.severity(),
            self.kind.title_key(),
            Provenance::live("inventory.filesystem"),
        )
        .with_component(format!("mount-{:016x}", mount_hash(&self.mount_point)))
        .with_summary(self.summary())
        .with_evidence(
            Evidence::new(
                class,
                at_ms,
                format!("inventory.filesystem.{}", self.kind.slug()),
                self.summary(),
            )
            .with_metric(format!("filesystem.{}", self.kind.slug())),
        )
    }
}

pub fn diff_filesystem_inventory(
    previous: &[DiskInfo],
    current: &[DiskInfo],
) -> Vec<FilesystemStateChange> {
    let previous = filesystem_snapshots(previous);
    let current = filesystem_snapshots(current);
    let previous_by_mount: BTreeMap<&str, &FilesystemSnapshot> = previous
        .iter()
        .map(|filesystem| (filesystem.mount_point.as_str(), filesystem))
        .collect();
    let current_by_mount: BTreeMap<&str, &FilesystemSnapshot> = current
        .iter()
        .map(|filesystem| (filesystem.mount_point.as_str(), filesystem))
        .collect();
    let mounts: std::collections::BTreeSet<&str> = previous_by_mount
        .keys()
        .chain(current_by_mount.keys())
        .copied()
        .collect();
    let mut changes = Vec::new();
    for mount in mounts {
        match (previous_by_mount.get(mount), current_by_mount.get(mount)) {
            (Some(old), None) => changes.push(FilesystemStateChange {
                mount_point: mount.to_string(),
                kind: FilesystemChangeKind::Disappeared,
                previous: Some(old.summary()),
                current: None,
                previous_state: Some(old.state),
                current_state: None,
            }),
            (None, Some(new)) => changes.push(FilesystemStateChange {
                mount_point: mount.to_string(),
                kind: FilesystemChangeKind::Appeared,
                previous: None,
                current: Some(new.summary()),
                previous_state: None,
                current_state: Some(new.state),
            }),
            (Some(old), Some(new)) => {
                if old.filesystem_type != new.filesystem_type {
                    changes.push(FilesystemStateChange {
                        mount_point: mount.to_string(),
                        kind: FilesystemChangeKind::FilesystemType,
                        previous: old.filesystem_type.clone(),
                        current: new.filesystem_type.clone(),
                        previous_state: Some(old.state),
                        current_state: Some(new.state),
                    });
                }
                if old.state != new.state {
                    changes.push(FilesystemStateChange {
                        mount_point: mount.to_string(),
                        kind: FilesystemChangeKind::CapacityState,
                        previous: Some(format!("{:?}", old.state)),
                        current: Some(format!("{:?}", new.state)),
                        previous_state: Some(old.state),
                        current_state: Some(new.state),
                    });
                }
            }
            (None, None) => {}
        }
    }
    changes
}

fn mount_hash(mount: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in mount.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filesystem(
        mount: &str,
        fs_type: &str,
        total: Option<u64>,
        available: Option<u64>,
    ) -> FilesystemInfo {
        FilesystemInfo {
            mount_point: mount.to_string(),
            fs_type: Some(fs_type.to_string()),
            total_bytes: total,
            available_bytes: available,
            inodes_total: None,
            inodes_free: None,
        }
    }

    fn disk(name: &str, filesystems: Vec<FilesystemInfo>) -> DiskInfo {
        DiskInfo {
            name: name.to_string(),
            kind: crate::model::snapshot::DiskKind::Physical,
            model: None,
            vendor: None,
            firmware: None,
            size_bytes: None,
            transport: None,
            logical_block_size: None,
            physical_block_size: None,
            rotational: None,
            read_only: None,
            removable: None,
            mount_points: filesystems
                .iter()
                .map(|filesystem| filesystem.mount_point.clone())
                .collect(),
            filesystems,
        }
    }

    #[test]
    fn capacity_states_use_explicit_thresholds() {
        assert_eq!(
            FilesystemState::from_capacity(Some(100), Some(30)),
            FilesystemState::Healthy
        );
        assert_eq!(
            FilesystemState::from_capacity(Some(100), Some(15)),
            FilesystemState::Attention
        );
        assert_eq!(
            FilesystemState::from_capacity(Some(100), Some(5)),
            FilesystemState::Degraded
        );
        assert_eq!(
            FilesystemState::from_capacity(Some(100), Some(2)),
            FilesystemState::Critical
        );
        assert_eq!(
            FilesystemState::from_capacity(None, Some(2)),
            FilesystemState::Unknown
        );
        assert_eq!(
            FilesystemState::from_capacity(Some(0), Some(0)),
            FilesystemState::Unknown
        );
    }

    #[test]
    fn inode_exhaustion_can_dominate_byte_capacity() {
        let disk = disk(
            "sda",
            vec![FilesystemInfo {
                mount_point: "/".to_string(),
                fs_type: Some("ext4".to_string()),
                total_bytes: Some(100),
                available_bytes: Some(80),
                inodes_total: Some(100),
                inodes_free: Some(1),
            }],
        );
        let snapshots = filesystem_snapshots(&[disk]);
        assert_eq!(snapshots[0].state, FilesystemState::Critical);
        assert_eq!(snapshots[0].inode_used_percent, Some(99.0));
        assert!(snapshots[0].summary().contains("inodes"));
    }

    #[test]
    fn snapshots_keep_one_row_per_mount_without_summing() {
        let disks = vec![
            disk(
                "sdb",
                vec![filesystem("/data", "ext4", Some(100), Some(50))],
            ),
            disk(
                "sda",
                vec![filesystem("/data", "ext4", Some(100), Some(10))],
            ),
        ];
        let snapshots = filesystem_snapshots(&disks);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].disk, "sda");
        assert_eq!(snapshots[0].used_percent, Some(90.0));
    }

    #[test]
    fn appeared_disappeared_and_capacity_changes_are_detected() {
        let previous = vec![
            disk("sda", vec![filesystem("/", "ext4", Some(100), Some(50))]),
            disk("sdb", vec![filesystem("/old", "ext4", Some(100), Some(50))]),
        ];
        let current = vec![
            disk("sda", vec![filesystem("/", "ext4", Some(100), Some(5))]),
            disk("sdc", vec![filesystem("/new", "xfs", Some(100), Some(80))]),
        ];
        let changes = diff_filesystem_inventory(&previous, &current);
        assert!(changes.iter().any(|change| {
            change.mount_point == "/" && change.kind == FilesystemChangeKind::CapacityState
        }));
        assert!(changes.iter().any(|change| {
            change.mount_point == "/old" && change.kind == FilesystemChangeKind::Disappeared
        }));
        assert!(changes.iter().any(|change| {
            change.mount_point == "/new" && change.kind == FilesystemChangeKind::Appeared
        }));
        let root = changes
            .iter()
            .find(|change| {
                change.mount_point == "/" && change.kind == FilesystemChangeKind::CapacityState
            })
            .unwrap();
        assert_eq!(root.severity(), IncidentSeverity::Warning);
    }

    #[test]
    fn filesystem_type_change_is_reported() {
        let previous = vec![disk(
            "sda",
            vec![filesystem("/data", "ext4", Some(100), Some(50))],
        )];
        let current = vec![disk(
            "sda",
            vec![filesystem("/data", "xfs", Some(100), Some(50))],
        )];
        let changes = diff_filesystem_inventory(&previous, &current);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, FilesystemChangeKind::FilesystemType);
        assert_eq!(changes[0].severity(), IncidentSeverity::Warning);
    }

    #[test]
    fn ordering_is_deterministic() {
        let previous = vec![disk(
            "sda",
            vec![
                filesystem("/z", "ext4", Some(100), Some(50)),
                filesystem("/a", "ext4", Some(100), Some(50)),
            ],
        )];
        let current = vec![disk(
            "sda",
            vec![
                filesystem("/a", "ext4", Some(100), Some(5)),
                filesystem("/z", "ext4", Some(100), Some(5)),
            ],
        )];
        let first = diff_filesystem_inventory(&previous, &current);
        let second = diff_filesystem_inventory(&previous, &current);
        assert_eq!(first, second);
        assert_eq!(first[0].mount_point, "/a");
        assert_eq!(first[1].mount_point, "/z");
    }

    #[test]
    fn conversion_redacts_personal_paths_and_keeps_provenance() {
        let mount = "/home/someone/Downloads";
        let change = FilesystemStateChange {
            mount_point: mount.to_string(),
            kind: FilesystemChangeKind::CapacityState,
            previous: Some("Healthy".to_string()),
            current: Some("Critical".to_string()),
            previous_state: Some(FilesystemState::Healthy),
            current_state: Some(FilesystemState::Critical),
        };
        let event = change.to_incident_event(42);
        assert!(!event.summary.contains("someone"));
        assert!(event.summary.contains("<redacted-path>"));
        assert_eq!(event.provenance.source, "inventory.filesystem");
        assert_eq!(event.category, EventCategory::Storage);
        assert!(!event.component.as_deref().unwrap().contains("someone"));
    }
}
