//! Read-only USB device inventory from `/sys/bus/usb/devices`.
//!
//! Interfaces (`1-2:1.0`) are skipped; only devices and hubs are listed.
//! Serial numbers are never read, no endpoints are accessed and no USB
//! traffic is captured.

use std::path::Path;

use crate::model::devices::UsbDevice;
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse};
use crate::platform::linux::system::sanitize_text;

fn parse_hex_u16(text: &str) -> Option<u16> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix("0x").unwrap_or(trimmed);
    u16::from_str_radix(digits, 16).ok()
}

fn parse_hex_u8(text: &str) -> Option<u8> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix("0x").unwrap_or(trimmed);
    u8::from_str_radix(digits, 16).ok()
}

/// Factual USB class names from the base class code.
pub fn usb_class_name(class: u8) -> String {
    match class {
        0x00 => "Defined at interface level",
        0x01 => "Audio",
        0x02 => "Communications",
        0x03 => "Human interface device",
        0x05 => "Physical",
        0x06 => "Still image",
        0x07 => "Printer",
        0x08 => "Mass storage",
        0x09 => "Hub",
        0x0a => "CDC data",
        0x0b => "Smart card",
        0x0d => "Content security",
        0x0e => "Video",
        0x0f => "Personal healthcare",
        0x10 => "Audio/video",
        0x11 => "Billboard",
        0x12 => "USB type-C bridge",
        0xdc => "Diagnostic",
        0xe0 => "Wireless controller",
        0xef => "Miscellaneous",
        0xfe => "Application specific",
        0xff => "Vendor specific",
        _ => "Unknown class",
    }
    .to_string()
}

/// Parent topology name: `3-1.2` -> `3-1`, `3-1` -> `usb3`, root hubs -> none.
pub fn parent_topology(name: &str) -> Option<String> {
    if name.starts_with("usb") {
        return None;
    }
    if let Some((parent, _)) = name.rsplit_once('.') {
        return Some(parent.to_string());
    }
    name.split_once('-').map(|(bus, _)| format!("usb{bus}"))
}

fn parse_max_power(text: &str) -> Option<u32> {
    let digits: String = text
        .trim()
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Collect USB devices below `root` (normally `/sys/bus/usb/devices`).
pub fn collect_usb_devices_from(root: &Path) -> Vec<UsbDevice> {
    let mut devices = Vec::new();
    for entry in list_dir(root) {
        if entry.contains(':') {
            continue; // interface, not a device
        }
        let dir = root.join(&entry);
        let class_id = read_attr(dir.join("bDeviceClass"))
            .ok()
            .flatten()
            .and_then(|value| parse_hex_u8(&value))
            .unwrap_or(0);
        let driver = std::fs::read_link(dir.join("driver"))
            .ok()
            .and_then(|target| {
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            });
        let manufacturer = read_attr(dir.join("manufacturer"))
            .ok()
            .flatten()
            .map(|value| sanitize_text(&value))
            .filter(|value| !value.is_empty());
        let product = read_attr(dir.join("product"))
            .ok()
            .flatten()
            .map(|value| sanitize_text(&value))
            .filter(|value| !value.is_empty());
        devices.push(UsbDevice {
            topology: entry.clone(),
            bus: read_parse(dir.join("busnum")),
            device_number: read_parse(dir.join("devnum")),
            vendor_id: read_attr(dir.join("idVendor"))
                .ok()
                .flatten()
                .and_then(|value| parse_hex_u16(&value)),
            product_id: read_attr(dir.join("idProduct"))
                .ok()
                .flatten()
                .and_then(|value| parse_hex_u16(&value)),
            manufacturer,
            product,
            class_id,
            class_name: usb_class_name(class_id),
            usb_version: read_attr(dir.join("version")).ok().flatten(),
            speed_mbps: read_parse::<f64>(dir.join("speed")),
            driver,
            max_power_ma: read_attr(dir.join("bMaxPower"))
                .ok()
                .flatten()
                .and_then(|value| parse_max_power(&value)),
            parent: parent_topology(&entry),
            is_hub: class_id == 0x09,
        });
    }
    // Root hubs first, then devices by bus and topology.
    devices.sort_by(|a, b| a.bus.cmp(&b.bus).then_with(|| a.topology.cmp(&b.topology)));
    devices
}

/// Collect USB inventory from the running system.
pub fn collect_usb_devices() -> Vec<UsbDevice> {
    collect_usb_devices_from(Path::new("/sys/bus/usb/devices"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, name: &str, value: &str) {
        fs::write(dir.join(name), value).unwrap();
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let hub = root.join("usb3");
        fs::create_dir(&hub).unwrap();
        write(&hub, "busnum", "3\n");
        write(&hub, "devnum", "1\n");
        write(&hub, "devpath", "0\n");
        write(&hub, "idVendor", "1d6b\n");
        write(&hub, "idProduct", "0002\n");
        write(&hub, "product", "xHCI Host Controller\n");
        write(&hub, "bDeviceClass", "09\n");
        write(&hub, "version", "2.00\n");
        write(&hub, "speed", "480\n");
        write(&hub, "bMaxPower", "0mA\n");

        let keyboard = root.join("3-1");
        fs::create_dir(&keyboard).unwrap();
        write(&keyboard, "busnum", "3\n");
        write(&keyboard, "devnum", "2\n");
        write(&keyboard, "devpath", "1\n");
        write(&keyboard, "idVendor", "0b05\n");
        write(&keyboard, "idProduct", "19b6\n");
        write(&keyboard, "manufacturer", "ASUSTek Computer Inc.\n");
        write(&keyboard, "product", "N-KEY Device\n");
        write(&keyboard, "bDeviceClass", "00\n");
        write(&keyboard, "version", "2.00\n");
        write(&keyboard, "speed", "12\n");
        write(&keyboard, "bMaxPower", "100mA\n");
        // Must never be read; the model has no field for it.
        write(&keyboard, "serial", "SECRET-SERIAL\n");

        let child_hub = root.join("3-1.2");
        fs::create_dir(&child_hub).unwrap();
        write(&child_hub, "busnum", "3\n");
        write(&child_hub, "devnum", "3\n");
        write(&child_hub, "idVendor", "2109\n");
        write(&child_hub, "idProduct", "2813\n");
        write(&child_hub, "bDeviceClass", "09\n");
        write(&child_hub, "speed", "480\n");

        let interface = root.join("3-1:1.0");
        fs::create_dir(&interface).unwrap();
        write(&interface, "bInterfaceClass", "03\n");
        dir
    }

    #[test]
    fn inventory_lists_devices_and_hubs_but_not_interfaces() {
        let dir = fixture();
        let devices = collect_usb_devices_from(dir.path());
        assert_eq!(devices.len(), 3, "{devices:#?}");
        let root_hub = devices.iter().find(|d| d.topology == "usb3").unwrap();
        assert_eq!(root_hub.parent, None);
        assert!(root_hub.is_hub);
        assert_eq!(root_hub.class_name, "Hub");

        let keyboard = devices.iter().find(|d| d.topology == "3-1").unwrap();
        assert_eq!(keyboard.vendor_id, Some(0x0b05));
        assert_eq!(keyboard.product_id, Some(0x19b6));
        assert_eq!(
            keyboard.manufacturer.as_deref(),
            Some("ASUSTek Computer Inc.")
        );
        assert_eq!(keyboard.product.as_deref(), Some("N-KEY Device"));
        assert_eq!(keyboard.parent.as_deref(), Some("usb3"));
        assert_eq!(keyboard.speed_mbps, Some(12.0));
        assert_eq!(keyboard.max_power_ma, Some(100));
        assert!(!keyboard.is_hub);

        let child = devices.iter().find(|d| d.topology == "3-1.2").unwrap();
        assert_eq!(child.parent.as_deref(), Some("3-1"));
    }

    #[test]
    fn topology_parents() {
        assert_eq!(parent_topology("usb1"), None);
        assert_eq!(parent_topology("2-1"), Some("usb2".to_string()));
        assert_eq!(parent_topology("2-1.4"), Some("2-1".to_string()));
        assert_eq!(parent_topology("2-1.4.2"), Some("2-1.4".to_string()));
    }

    #[test]
    fn max_power_parsing() {
        assert_eq!(parse_max_power("100mA"), Some(100));
        assert_eq!(parse_max_power("500mA"), Some(500));
        assert_eq!(parse_max_power("0mA"), Some(0));
        assert_eq!(parse_max_power("n/a"), None);
    }

    #[test]
    fn class_names_are_factual() {
        assert_eq!(usb_class_name(0x09), "Hub");
        assert_eq!(usb_class_name(0x03), "Human interface device");
        assert_eq!(usb_class_name(0x08), "Mass storage");
        assert_eq!(usb_class_name(0xff), "Vendor specific");
    }

    #[test]
    fn missing_optional_attributes_stay_absent() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("1-1");
        fs::create_dir(&device).unwrap();
        write(&device, "idVendor", "1234\n");
        let devices = collect_usb_devices_from(dir.path());
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].product, None);
        assert_eq!(devices[0].manufacturer, None);
        assert_eq!(devices[0].speed_mbps, None);
    }
}
