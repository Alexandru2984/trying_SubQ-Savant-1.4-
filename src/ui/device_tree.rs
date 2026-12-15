//! Hierarchical ordering for PCI and USB inventory rows.

use hardwarescope::model::devices::{PciDevice, UsbDevice};

pub(crate) fn flatten_pci(devices: &[PciDevice]) -> Vec<(usize, &PciDevice)> {
    use std::collections::HashMap;
    let mut children: HashMap<String, Vec<&PciDevice>> = HashMap::new();
    for device in devices {
        children
            .entry(device.parent.clone().unwrap_or_default())
            .or_default()
            .push(device);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| a.address.cmp(&b.address));
    }
    fn walk<'a>(
        parent: &str,
        depth: usize,
        children: &HashMap<String, Vec<&'a PciDevice>>,
        out: &mut Vec<(usize, &'a PciDevice)>,
    ) {
        if depth > 16 {
            return;
        }
        if let Some(list) = children.get(parent) {
            for device in list {
                out.push((depth, device));
                walk(&device.address, depth + 1, children, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, &children, &mut out);
    let seen: std::collections::HashSet<&str> = out
        .iter()
        .map(|(_, device)| device.address.as_str())
        .collect();
    for device in devices {
        if !seen.contains(device.address.as_str()) {
            out.push((0, device));
        }
    }
    out
}

pub(crate) fn flatten_usb(devices: &[UsbDevice]) -> Vec<(usize, &UsbDevice)> {
    use std::collections::HashMap;
    let mut children: HashMap<String, Vec<&UsbDevice>> = HashMap::new();
    for device in devices {
        children
            .entry(device.parent.clone().unwrap_or_default())
            .or_default()
            .push(device);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| a.topology.cmp(&b.topology));
    }
    fn walk<'a>(
        parent: &str,
        depth: usize,
        children: &HashMap<String, Vec<&'a UsbDevice>>,
        out: &mut Vec<(usize, &'a UsbDevice)>,
    ) {
        if depth > 16 {
            return;
        }
        if let Some(list) = children.get(parent) {
            for device in list {
                out.push((depth, device));
                walk(&device.topology, depth + 1, children, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, &children, &mut out);
    let seen: std::collections::HashSet<&str> = out
        .iter()
        .map(|(_, device)| device.topology.as_str())
        .collect();
    for device in devices {
        if !seen.contains(device.topology.as_str()) {
            out.push((0, device));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pci(address: &str, parent: Option<&str>) -> PciDevice {
        PciDevice {
            address: address.to_string(),
            parent: parent.map(str::to_string),
            ..PciDevice::default()
        }
    }

    fn usb(topology: &str, parent: Option<&str>) -> UsbDevice {
        UsbDevice {
            topology: topology.to_string(),
            parent: parent.map(str::to_string),
            ..UsbDevice::default()
        }
    }

    #[test]
    fn pci_tree_orders_parent_before_children_and_keeps_orphans() {
        let devices = vec![
            pci("0000:01:00.0", Some("0000:00:01.0")),
            pci("0000:00:01.0", None),
            pci("0000:02:00.0", Some("0000:99:00.0")),
        ];
        let rows = flatten_pci(&devices);
        let order: Vec<(&str, usize)> = rows
            .iter()
            .map(|(depth, device)| (device.address.as_str(), *depth))
            .collect();
        assert_eq!(
            order,
            vec![
                ("0000:00:01.0", 0),
                ("0000:01:00.0", 1),
                ("0000:02:00.0", 0)
            ]
        );
    }

    #[test]
    fn usb_tree_nests_by_topology() {
        let devices = vec![
            usb("3-1.2", Some("3-1")),
            usb("usb3", None),
            usb("3-1", Some("usb3")),
        ];
        let rows = flatten_usb(&devices);
        let order: Vec<(&str, usize)> = rows
            .iter()
            .map(|(depth, device)| (device.topology.as_str(), *depth))
            .collect();
        assert_eq!(order, vec![("usb3", 0), ("3-1", 1), ("3-1.2", 2)]);
    }
}
