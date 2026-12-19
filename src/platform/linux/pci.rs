//! Read-only PCI inventory from `/sys/bus/pci/devices`.
//!
//! Only sysfs attributes are read. PCI configuration space is never accessed
//! directly and never written.

use std::path::Path;

use crate::model::Availability;
use crate::model::devices::{PciAerCounters, PciDevice};
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};

/// Read-only PCIe AER counter files are small text tables.
const MAX_AER_BYTES: u64 = 64 * 1024;
const MAX_AER_ENTRIES: usize = 128;

fn parse_aer_counters(text: &str) -> std::collections::BTreeMap<String, u64> {
    text.lines()
        .take(MAX_AER_ENTRIES)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            // TOTAL_ERR_* already aggregates the entries above it.
            if name.starts_with("TOTAL") {
                return None;
            }
            let value = fields.next()?.parse::<u64>().ok()?;
            Some((name.to_string(), value))
        })
        .collect()
}

fn collect_aer(dir: &Path) -> PciAerCounters {
    let mut counters = PciAerCounters::default();
    let mut availability = Availability::Unsupported;
    let mut permission_denied = false;
    let mut files_present = false;
    for (file, target) in [
        ("aer_dev_correctable", 0u8),
        ("aer_dev_nonfatal", 1),
        ("aer_dev_fatal", 2),
    ] {
        let path = dir.join(file);
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                permission_denied = true;
                continue;
            }
            Err(_) => continue,
        };
        files_present = true;
        if metadata.len() > MAX_AER_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let parsed = parse_aer_counters(&text);
        if !parsed.is_empty() {
            availability = Availability::Available;
        } else if availability == Availability::Unsupported {
            availability = Availability::NotSampled;
        }
        match target {
            0 => counters.correctable = parsed,
            1 => counters.nonfatal = parsed,
            _ => counters.fatal = parsed,
        }
    }
    counters.availability = if availability == Availability::Available {
        Availability::Available
    } else if permission_denied {
        Availability::PermissionRestricted
    } else if files_present {
        Availability::NotSampled
    } else {
        Availability::Unsupported
    };
    counters
}

fn parse_hex_u32(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix("0x").unwrap_or(trimmed);
    u32::from_str_radix(digits, 16).ok()
}

/// Human-readable base class plus common subclasses. Names describe the class
/// only; no marketing device name is invented.
pub fn class_name(class_id: u32) -> String {
    let base = (class_id >> 16) & 0xff;
    let subclass = (class_id >> 8) & 0xff;
    match base {
        0x00 => "Unclassified".to_string(),
        0x01 => match subclass {
            0x01 => "IDE controller".to_string(),
            0x06 => "SATA controller".to_string(),
            0x08 => "Non-volatile memory controller".to_string(),
            0x07 => "Serial Attached SCSI controller".to_string(),
            _ => "Mass storage controller".to_string(),
        },
        0x02 => match subclass {
            0x00 => "Ethernet controller".to_string(),
            0x80 => "Network controller".to_string(),
            _ => "Network controller".to_string(),
        },
        0x03 => match subclass {
            0x00 => "VGA compatible controller".to_string(),
            0x01 => "XGA controller".to_string(),
            0x02 => "3D controller".to_string(),
            _ => "Display controller".to_string(),
        },
        0x04 => "Multimedia controller".to_string(),
        0x05 => "Memory controller".to_string(),
        0x06 => match subclass {
            0x00 => "Host bridge".to_string(),
            0x01 => "ISA bridge".to_string(),
            0x04 => "PCI bridge".to_string(),
            0x07 => "CardBus bridge".to_string(),
            _ => "Bridge".to_string(),
        },
        0x07 => "Communication controller".to_string(),
        0x08 => "System peripheral".to_string(),
        0x09 => "Input device controller".to_string(),
        0x0a => "Docking station".to_string(),
        0x0b => "Processor".to_string(),
        0x0c => match subclass {
            0x03 => "USB controller".to_string(),
            _ => "Serial bus controller".to_string(),
        },
        0x0d => "Wireless controller".to_string(),
        0x0e => "Intelligent I/O controller".to_string(),
        0x0f => "Satellite communication controller".to_string(),
        0x10 => "Encryption controller".to_string(),
        0x11 => "Signal processing controller".to_string(),
        0x12 => "Processing accelerator".to_string(),
        0x13 => "Non-essential instrumentation".to_string(),
        0x40 => "Coprocessor".to_string(),
        _ => format!("PCI class 0x{base:02x}"),
    }
}

fn is_pci_address(name: &str) -> bool {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() != 3 {
        return false;
    }
    parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].split('.').count() == 2
        && parts
            .iter()
            .flat_map(|part| part.chars())
            .all(|character| character.is_ascii_hexdigit() || character == ':' || character == '.')
}

/// Nearest ancestor directory that names a PCI address.
fn parent_from_path(path: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(path).ok()?;
    canonical
        .ancestors()
        .skip(1)
        .filter_map(|ancestor| ancestor.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .find(|name| is_pci_address(name))
}

/// Collect PCI functions below `root` (normally `/sys/bus/pci/devices`).
pub fn collect_pci_devices_from(root: &Path) -> Vec<PciDevice> {
    let mut devices = Vec::new();
    for entry in list_dir(root) {
        let dir = root.join(&entry);
        let Some(vendor_id) = read_attr(dir.join("vendor"))
            .ok()
            .flatten()
            .and_then(|v| parse_hex_u32(&v))
            .map(|v| v as u16)
        else {
            continue;
        };
        let device_id = read_attr(dir.join("device"))
            .ok()
            .flatten()
            .and_then(|v| parse_hex_u32(&v))
            .map(|v| v as u16)
            .unwrap_or(0);
        let class_id = read_attr(dir.join("class"))
            .ok()
            .flatten()
            .and_then(|v| parse_hex_u32(&v))
            .unwrap_or(0);
        let subsystem_vendor_id = read_attr(dir.join("subsystem_vendor"))
            .ok()
            .flatten()
            .and_then(|v| parse_hex_u32(&v))
            .map(|v| v as u16);
        let subsystem_device_id = read_attr(dir.join("subsystem_device"))
            .ok()
            .flatten()
            .and_then(|v| parse_hex_u32(&v))
            .map(|v| v as u16);
        let driver = std::fs::read_link(dir.join("driver"))
            .ok()
            .and_then(|target| {
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            });
        let iommu_group = std::fs::read_link(dir.join("iommu_group"))
            .ok()
            .and_then(|target| target.file_name()?.to_str()?.parse().ok());
        devices.push(PciDevice {
            address: entry,
            vendor_id,
            device_id,
            subsystem_vendor_id,
            subsystem_device_id,
            class_id,
            class_name: class_name(class_id),
            driver,
            parent: parent_from_path(&dir),
            numa_node: read_parse(dir.join("numa_node")),
            iommu_group,
            current_link_speed: read_attr(dir.join("current_link_speed")).ok().flatten(),
            max_link_speed: read_attr(dir.join("max_link_speed")).ok().flatten(),
            current_link_width: read_parse(dir.join("current_link_width")),
            max_link_width: read_parse(dir.join("max_link_width")),
            aer: collect_aer(&dir),
        });
    }
    devices.sort_by(|a, b| a.address.cmp(&b.address));
    devices
}

/// Collect PCI inventory from the running system.
pub fn collect_pci_devices() -> Vec<PciDevice> {
    collect_pci_devices_from(Path::new("/sys/bus/pci/devices"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let gpu = dir.path().join("0000:6a:00.0");
        fs::create_dir(&gpu).unwrap();
        fs::write(gpu.join("vendor"), "0x1002\n").unwrap();
        fs::write(gpu.join("device"), "0x13c0\n").unwrap();
        fs::write(gpu.join("class"), "0x030000\n").unwrap();
        fs::write(gpu.join("subsystem_vendor"), "0x1002\n").unwrap();
        fs::write(gpu.join("subsystem_device"), "0x0123\n").unwrap();
        fs::write(gpu.join("numa_node"), "0\n").unwrap();
        fs::write(gpu.join("current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(gpu.join("max_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(gpu.join("current_link_width"), "8\n").unwrap();
        fs::write(gpu.join("max_link_width"), "16\n").unwrap();
        fs::write(
            gpu.join("aer_dev_correctable"),
            "RxErr 2\nBadTLP 0\nTOTAL_ERR_COR 2\n",
        )
        .unwrap();
        fs::write(
            gpu.join("aer_dev_nonfatal"),
            "UnsupReq 1\nTOTAL_ERR_NONFATAL 1\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("drivers/amdgpu")).unwrap();
        std::os::unix::fs::symlink("../../../drivers/amdgpu", gpu.join("driver")).unwrap();
        fs::create_dir_all(dir.path().join("iommu/12")).unwrap();
        std::os::unix::fs::symlink("../../iommu/12", gpu.join("iommu_group")).unwrap();

        let bridge = dir.path().join("0000:00:01.0");
        fs::create_dir(&bridge).unwrap();
        fs::write(bridge.join("vendor"), "0x1022\n").unwrap();
        fs::write(bridge.join("device"), "0x14d4\n").unwrap();
        fs::write(bridge.join("class"), "0x060400\n").unwrap();
        dir
    }

    #[test]
    fn inventory_reads_targeted_attributes() {
        let dir = fixture();
        let devices = collect_pci_devices_from(dir.path());
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].address, "0000:00:01.0");
        let gpu = &devices[1];
        assert_eq!(gpu.vendor_id, 0x1002);
        assert_eq!(gpu.device_id, 0x13c0);
        assert_eq!(gpu.class_name, "VGA compatible controller");
        assert_eq!(gpu.driver.as_deref(), Some("amdgpu"));
        assert_eq!(gpu.iommu_group, Some(12));
        assert_eq!(gpu.current_link_width, Some(8));
        assert_eq!(gpu.max_link_width, Some(16));
        assert_eq!(gpu.numa_node, Some(0));
        assert_eq!(gpu.parent, None);
        assert_eq!(gpu.aer.availability, Availability::Available);
        assert_eq!(gpu.aer.correctable_total(), 2);
        assert_eq!(gpu.aer.nonfatal_total(), 1);
        assert_eq!(gpu.aer.fatal_total(), 0);
        assert!(!gpu.aer.correctable.contains_key("TOTAL_ERR_COR"));
        assert_eq!(devices[0].aer.availability, Availability::Unsupported);
    }

    #[test]
    fn malformed_aer_entries_are_ignored() {
        let parsed = parse_aer_counters("RxErr bad\nBadTLP 3\nTOTAL_ERR_COR 3\n");
        assert_eq!(parsed.get("BadTLP"), Some(&3));
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn pci_bridge_hierarchy_is_derived_from_sysfs_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bridge = root.join("0000:00:01.0");
        let child = bridge.join("0000:01:00.0");
        fs::create_dir_all(&child).unwrap();
        for (path, vendor, device, class) in [
            (&bridge, "0x1022", "0x14d4", "0x060400"),
            (&child, "0x10de", "0x2d59", "0x030200"),
        ] {
            fs::write(path.join("vendor"), vendor).unwrap();
            fs::write(path.join("device"), device).unwrap();
            fs::write(path.join("class"), class).unwrap();
        }
        std::os::unix::fs::symlink(&child, root.join("0000:01:00.0")).unwrap();
        let devices = collect_pci_devices_from(root);
        assert_eq!(devices.len(), 2);
        let child = devices
            .iter()
            .find(|d| d.address == "0000:01:00.0")
            .unwrap();
        assert_eq!(child.parent.as_deref(), Some("0000:00:01.0"));
        let bridge = devices
            .iter()
            .find(|d| d.address == "0000:00:01.0")
            .unwrap();
        assert_eq!(bridge.parent, None);
    }

    #[test]
    fn missing_attributes_are_optional_not_zero() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("0000:00:1f.3");
        fs::create_dir(&device).unwrap();
        fs::write(device.join("vendor"), "0x8086\n").unwrap();
        fs::write(device.join("device"), "0x7a50\n").unwrap();
        let devices = collect_pci_devices_from(dir.path());
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].driver, None);
        assert_eq!(devices[0].numa_node, None);
        assert_eq!(devices[0].current_link_speed, None);
        assert_eq!(devices[0].iommu_group, None);
    }

    #[test]
    fn class_names_are_factual() {
        assert_eq!(class_name(0x030000), "VGA compatible controller");
        assert_eq!(class_name(0x030200), "3D controller");
        assert_eq!(class_name(0x010802), "Non-volatile memory controller");
        assert_eq!(class_name(0x020000), "Ethernet controller");
        assert_eq!(class_name(0x060400), "PCI bridge");
        assert_eq!(class_name(0x0c0330), "USB controller");
        assert!(class_name(0x990000).contains("0x99"));
    }

    #[test]
    fn malformed_entries_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("0000:00:00.0");
        fs::create_dir(&device).unwrap();
        fs::write(device.join("vendor"), "not-hex\n").unwrap();
        assert!(collect_pci_devices_from(dir.path()).is_empty());
    }
}
