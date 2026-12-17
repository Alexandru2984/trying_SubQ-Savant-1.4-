//! Read-only storage-controller and firmware/driver metadata.
//!
//! Sources: `/sys/class/nvme`, `/sys/class/scsi_host` and `/sys/class/ata_link`.
//! Only descriptive attributes are read. Unique identifiers (serials, WWNs,
//! UUIDs) are never read, and nothing is written.

use std::path::Path;

use crate::model::Availability;
use crate::model::devices::StorageController;
use crate::platform::linux::sysfs::{list_dir, read_attr};

fn read_field(directory: &Path, name: &str, denied: &mut bool) -> Option<String> {
    match read_attr(directory.join(name)) {
        Ok(value) => value
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty()),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            *denied = true;
            None
        }
        Err(_) => None,
    }
}

/// Availability from observed access results. Missing drivers/data stay
/// `Available` because the controller itself is readable; only a refused read
/// is reported as restricted.
pub fn controller_availability(permission_denied: bool) -> Availability {
    if permission_denied {
        Availability::PermissionRestricted
    } else {
        Availability::Available
    }
}

fn driver_of(directory: &Path) -> Option<String> {
    std::fs::read_link(directory.join("device/driver"))
        .ok()
        .and_then(|target| {
            target
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
}

/// Collect controllers below explicit sysfs roots (testable with fixtures).
pub fn collect_storage_controllers_from(
    nvme_root: &Path,
    scsi_root: &Path,
    ata_root: &Path,
) -> Vec<StorageController> {
    let mut controllers = Vec::new();

    for entry in list_dir(nvme_root) {
        let Some(index) = entry
            .strip_prefix("nvme")
            .and_then(|id| id.parse::<u32>().ok())
        else {
            continue;
        };
        let _ = index;
        let directory = nvme_root.join(&entry);
        let mut denied = false;
        let controller = StorageController {
            kind: "nvme".to_string(),
            name: entry.clone(),
            driver: driver_of(&directory).or_else(|| Some("nvme".to_string())),
            model: read_field(&directory, "model", &mut denied),
            firmware: read_field(&directory, "firmware_rev", &mut denied),
            state: read_field(&directory, "state", &mut denied),
            speed: None,
            availability: controller_availability(denied),
        };
        controllers.push(controller);
    }

    for entry in list_dir(scsi_root) {
        if !entry.starts_with("host") {
            continue;
        }
        let directory = scsi_root.join(&entry);
        let mut denied = false;
        let driver = read_field(&directory, "proc_name", &mut denied);
        let controller = StorageController {
            kind: "scsi_host".to_string(),
            name: entry.clone(),
            driver: driver.or_else(|| driver_of(&directory)),
            model: None,
            firmware: read_field(&directory, "version_fw", &mut denied),
            state: read_field(&directory, "state", &mut denied),
            speed: None,
            availability: controller_availability(denied),
        };
        controllers.push(controller);
    }

    for entry in list_dir(ata_root) {
        if !entry.starts_with("link") {
            continue;
        }
        let directory = ata_root.join(&entry);
        let mut denied = false;
        let current = read_field(&directory, "sata_spd", &mut denied);
        let limit = read_field(&directory, "hw_sata_spd_limit", &mut denied);
        let speed = match (current, limit) {
            (Some(current), Some(limit)) => Some(format!("{current} (hw limit {limit})")),
            (Some(current), None) => Some(current),
            _ => None,
        };
        let controller = StorageController {
            kind: "ata_link".to_string(),
            name: entry.clone(),
            driver: None,
            model: None,
            firmware: None,
            state: read_field(&directory, "class", &mut denied),
            speed,
            availability: controller_availability(denied),
        };
        controllers.push(controller);
    }

    controllers.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.name.cmp(&b.name)));
    controllers
}

/// Collect from the running system.
pub fn collect_storage_controllers() -> Vec<StorageController> {
    collect_storage_controllers_from(
        Path::new("/sys/class/nvme"),
        Path::new("/sys/class/scsi_host"),
        Path::new("/sys/class/ata_link"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, name: &str, value: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), value).unwrap();
    }

    #[test]
    fn nvme_metadata_is_read_without_unique_identifiers() {
        let dir = tempfile::tempdir().unwrap();
        let nvme = dir.path().join("nvme");
        let device = nvme.join("nvme0");
        write(&device, "model", "Example NVMe SSD\n");
        write(&device, "firmware_rev", "1.2.3\n");
        write(&device, "state", "live\n");
        write(&device, "transport", "pcie\n");
        // Must never be read or surfaced.
        write(&device, "serial", "SECRET-SERIAL\n");
        write(&device, "wwid", "SECRET-WWID\n");
        let controllers = collect_storage_controllers_from(
            &nvme,
            &dir.path().join("scsi"),
            &dir.path().join("ata"),
        );
        let controller = &controllers[0];
        assert_eq!(controller.kind, "nvme");
        assert_eq!(controller.name, "nvme0");
        assert_eq!(controller.model.as_deref(), Some("Example NVMe SSD"));
        assert_eq!(controller.firmware.as_deref(), Some("1.2.3"));
        assert_eq!(controller.state.as_deref(), Some("live"));
        let debug = format!("{controller:?}");
        assert!(
            !debug.contains("SECRET"),
            "identifiers must not leak: {debug}"
        );
    }

    #[test]
    fn scsi_host_and_ata_link_fields_are_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let scsi = dir.path().join("scsi_host");
        write(&scsi.join("host0"), "proc_name", "nvme\n");
        write(&scsi.join("host0"), "state", "running\n");
        let ata = dir.path().join("ata_link");
        write(&ata.join("link0"), "sata_spd", "6.0 Gbps\n");
        write(&ata.join("link0"), "hw_sata_spd_limit", "6.0 Gbps\n");
        let controllers = collect_storage_controllers_from(&dir.path().join("nvme"), &scsi, &ata);
        let scsi_controller = controllers.iter().find(|c| c.kind == "scsi_host").unwrap();
        assert_eq!(scsi_controller.driver.as_deref(), Some("nvme"));
        assert_eq!(scsi_controller.state.as_deref(), Some("running"));
        let ata_controller = controllers.iter().find(|c| c.kind == "ata_link").unwrap();
        assert_eq!(
            ata_controller.speed.as_deref(),
            Some("6.0 Gbps (hw limit 6.0 Gbps)")
        );
    }

    #[test]
    fn missing_roots_and_fields_are_empty_not_invented() {
        let dir = tempfile::tempdir().unwrap();
        let controllers = collect_storage_controllers_from(
            &dir.path().join("no-nvme"),
            &dir.path().join("no-scsi"),
            &dir.path().join("no-ata"),
        );
        assert!(controllers.is_empty());
        let nvme = dir.path().join("nvme");
        fs::create_dir_all(nvme.join("nvme1")).unwrap();
        let controllers =
            collect_storage_controllers_from(&nvme, &dir.path().join("s"), &dir.path().join("a"));
        assert_eq!(controllers.len(), 1);
        assert_eq!(controllers[0].model, None);
        assert_eq!(controllers[0].firmware, None);
        assert_eq!(controllers[0].availability, Availability::Available);
    }

    #[test]
    fn permission_denied_is_distinguished() {
        assert_eq!(controller_availability(false), Availability::Available);
        assert_eq!(
            controller_availability(true),
            Availability::PermissionRestricted
        );
    }

    #[test]
    fn ordering_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let nvme = dir.path().join("nvme");
        fs::create_dir_all(nvme.join("nvme1")).unwrap();
        fs::create_dir_all(nvme.join("nvme0")).unwrap();
        let scsi = dir.path().join("scsi");
        fs::create_dir_all(scsi.join("host0")).unwrap();
        let controllers = collect_storage_controllers_from(&nvme, &scsi, &dir.path().join("ata"));
        let keys: Vec<(&str, &str)> = controllers
            .iter()
            .map(|controller| (controller.kind.as_str(), controller.name.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![("nvme", "nvme0"), ("nvme", "nvme1"), ("scsi_host", "host0")]
        );
    }
}
