//! Read-only SMBIOS/DMI memory-device inventory.
//!
//! Source: `/sys/firmware/dmi/entries/17-*/raw` (SMBIOS type 17, "Memory
//! Device"). Those entries are commonly root-only, so a refusal is reported as
//! `permission_restricted` instead of pretending there are no modules. Serial
//! numbers and asset tags are never retained. Bank locator and the non-secret
//! part number are hardware inventory fields and are bounded like every other
//! SMBIOS string.

use std::path::Path;

use crate::model::Availability;
use crate::model::devices::{DmiMemoryInventory, MemoryDevice};
use crate::platform::linux::sysfs::list_dir;

/// SMBIOS structures are small; anything larger is rejected without reading.
pub const MAX_DMI_ENTRY_BYTES: u64 = 4096;
/// Maximum string length retained from an SMBIOS string table.
pub const MAX_STRING: usize = 128;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DmiMemoryError {
    #[error("not a type 17 memory-device structure")]
    NotMemoryDevice,
    #[error("memory-device structure is truncated")]
    Truncated,
}

fn u16_at(raw: &[u8], offset: usize) -> Option<u16> {
    raw.get(offset..offset + 2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(raw: &[u8], offset: usize) -> Option<u32> {
    raw.get(offset..offset + 4)
        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Parse the string table following the formatted structure. Stops at the
/// double NUL terminator and bounds each retained string.
fn string_table(bytes: &[u8]) -> Vec<String> {
    let mut strings = Vec::new();
    let mut current = Vec::new();
    for byte in bytes {
        if *byte == 0 {
            if current.is_empty() {
                break;
            }
            strings.push(
                crate::platform::linux::system::sanitize_text(&String::from_utf8_lossy(&current))
                    .chars()
                    .take(MAX_STRING)
                    .collect(),
            );
            current.clear();
            if strings.len() >= 64 {
                break;
            }
        } else {
            current.push(*byte);
        }
    }
    strings
}

pub fn form_factor_name(code: u8) -> String {
    match code {
        1 => "Other",
        2 => "Unknown",
        3 => "SIMM",
        4 => "SIP",
        5 => "Chip",
        6 => "DIP",
        7 => "ZIP",
        8 => "Proprietary card",
        9 => "DIMM",
        10 => "TSOP",
        11 => "Row of chips",
        12 => "RIMM",
        13 => "SODIMM",
        14 => "SRIMM",
        15 => "FB-DIMM",
        16 => "Die",
        other => return format!("Reported code {other}"),
    }
    .to_string()
}

pub fn memory_type_name(code: u8) -> String {
    match code {
        1 => "Other",
        2 => "Unknown",
        3 => "DRAM",
        7 => "RAM",
        9 => "Flash",
        15 => "SDRAM",
        17 => "RDRAM",
        18 => "DDR",
        19 => "DDR2",
        24 => "DDR3",
        26 => "DDR4",
        30 => "LPDDR4",
        34 => "DDR5",
        35 => "LPDDR5",
        other => return format!("Reported code {other}"),
    }
    .to_string()
}

/// Parse one SMBIOS type 17 structure. Serial number and asset tag string
/// indices are deliberately ignored; bank locator and part number are kept.
pub fn parse_memory_device(raw: &[u8]) -> Result<MemoryDevice, DmiMemoryError> {
    if raw.len() < 4 {
        return Err(DmiMemoryError::Truncated);
    }
    if raw[0] != 17 {
        return Err(DmiMemoryError::NotMemoryDevice);
    }
    let formatted_length = raw[1] as usize;
    if formatted_length < 0x15 || formatted_length > raw.len() {
        return Err(DmiMemoryError::Truncated);
    }
    // Older SMBIOS versions have shorter structures. Fields past the declared
    // length are absent; the bytes there belong to the string table.
    let (raw, table) = raw.split_at(formatted_length);
    let strings = string_table(table);
    let string_at = |offset: usize| -> Option<String> {
        let index = (*raw.get(offset)? as usize).checked_sub(1)?;
        strings.get(index).cloned()
    };

    let size_field = u16_at(raw, 0x0C).unwrap_or(0xFFFF);
    let size_bytes = if size_field == 0xFFFF {
        None
    } else if size_field == 0x7FFF {
        // Extended size in MiB.
        u32_at(raw, 0x1C).map(|mib| mib as u64 * 1024 * 1024)
    } else if size_field & 0x8000 != 0 {
        Some((size_field & 0x7FFF) as u64 * 1024)
    } else {
        Some(size_field as u64 * 1024 * 1024)
    };

    Ok(MemoryDevice {
        slot: string_at(0x10),
        size_bytes,
        form_factor: raw.get(0x0E).map(|code| form_factor_name(*code)),
        memory_type: raw.get(0x12).map(|code| memory_type_name(*code)),
        speed_mt_s: u16_at(raw, 0x15)
            .filter(|value| *value != 0 && *value != 0xFFFF)
            .map(u32::from),
        configured_speed_mt_s: u16_at(raw, 0x20)
            .filter(|value| *value != 0 && *value != 0xFFFF)
            .map(u32::from),
        manufacturer: string_at(0x17),
        bank_locator: string_at(0x11),
        part_number: string_at(0x1A),
        availability: Availability::Available,
    })
}

/// Collect memory devices below an SMBIOS entries directory.
pub fn collect_memory_devices_from(entries: &Path) -> DmiMemoryInventory {
    if !entries.is_dir() {
        return DmiMemoryInventory {
            devices: Vec::new(),
            availability: Availability::Unsupported,
        };
    }
    let mut names: Vec<String> = list_dir(entries)
        .into_iter()
        .filter(|entry| entry.starts_with("17-"))
        .collect();
    names.sort();
    let mut devices = Vec::new();
    let mut permission_denied = false;
    for entry in names {
        let path = entries.join(&entry).join("raw");
        match crate::file_io::read_regular(&path, MAX_DMI_ENTRY_BYTES) {
            Ok(bytes) => match parse_memory_device(&bytes) {
                Ok(device) => devices.push(device),
                Err(_) => devices.push(MemoryDevice {
                    availability: Availability::InvalidReading,
                    ..MemoryDevice::default()
                }),
            },
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                permission_denied = true;
            }
            Err(_) => {}
        }
    }
    let availability = if devices
        .iter()
        .any(|device| device.availability.is_available())
    {
        Availability::Available
    } else if permission_denied {
        Availability::PermissionRestricted
    } else if devices.is_empty() {
        Availability::Unsupported
    } else {
        Availability::InvalidReading
    };
    DmiMemoryInventory {
        devices,
        availability,
    }
}

/// Collect from the running system.
pub fn collect_memory_devices() -> DmiMemoryInventory {
    collect_memory_devices_from(Path::new("/sys/firmware/dmi/entries"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device_structure() -> Vec<u8> {
        let mut raw = vec![0u8; 0x28];
        raw[0] = 17;
        raw[1] = 0x28;
        raw[2..4].copy_from_slice(&0x1000u16.to_le_bytes());
        raw[0x0C..0x0E].copy_from_slice(&0x4000u16.to_le_bytes()); // 16 GiB
        raw[0x0E] = 9; // DIMM
        raw[0x10] = 1; // device locator
        raw[0x11] = 6; // bank locator
        raw[0x12] = 26; // DDR4
        raw[0x15..0x17].copy_from_slice(&3200u16.to_le_bytes());
        raw[0x17] = 2; // manufacturer
        raw[0x18] = 3; // serial (ignored)
        raw[0x19] = 4; // asset tag (ignored)
        raw[0x1A] = 5; // part number (ignored)
        raw[0x20..0x22].copy_from_slice(&2933u16.to_le_bytes());
        raw.extend_from_slice(
            b"DIMM_A1\0ExampleVendor\0SECRET-SERIAL\0SECRET-ASSET\0M471A2K43DB1-CWE\0BANK0\0\0",
        );
        raw
    }

    #[test]
    fn a_short_structure_from_an_old_smbios_version_is_parsed() {
        let mut raw = device_structure();
        raw.truncate(0x15);
        raw[1] = 0x15;
        raw.extend_from_slice(b"D\0\0");
        let device = parse_memory_device(&raw).unwrap();
        assert_eq!(device.slot.as_deref(), Some("D"));
        assert_eq!(device.size_bytes, Some(16 * 1024 * 1024 * 1024));
        assert_eq!(device.manufacturer, None);
        assert_eq!(device.part_number, None);
        assert_eq!(device.speed_mt_s, None);
    }

    #[test]
    fn parses_known_fields_and_ignores_identifiers() {
        let device = parse_memory_device(&device_structure()).unwrap();
        assert_eq!(device.slot.as_deref(), Some("DIMM_A1"));
        assert_eq!(device.bank_locator.as_deref(), Some("BANK0"));
        assert_eq!(device.part_number.as_deref(), Some("M471A2K43DB1-CWE"));
        assert_eq!(device.manufacturer.as_deref(), Some("ExampleVendor"));
        assert_eq!(device.size_bytes, Some(16 * 1024 * 1024 * 1024));
        assert_eq!(device.form_factor.as_deref(), Some("DIMM"));
        assert_eq!(device.memory_type.as_deref(), Some("DDR4"));
        assert_eq!(device.speed_mt_s, Some(3200));
        assert_eq!(device.configured_speed_mt_s, Some(2933));
        assert_eq!(device.availability, Availability::Available);
        let debug = format!("{device:?}");
        assert!(
            !debug.contains("SECRET"),
            "identifiers must not leak: {debug}"
        );
    }

    #[test]
    fn size_encodings_are_documented() {
        let mut raw = device_structure();
        raw[0x0C..0x0E].copy_from_slice(&0xC000u16.to_le_bytes()); // KiB units
        assert_eq!(
            parse_memory_device(&raw).unwrap().size_bytes,
            Some(16 * 1024 * 1024)
        );
        let mut raw = device_structure();
        raw[0x0C..0x0E].copy_from_slice(&0x7FFFu16.to_le_bytes());
        raw[0x1C..0x20].copy_from_slice(&65536u32.to_le_bytes()); // 64 GiB in MiB
        assert_eq!(
            parse_memory_device(&raw).unwrap().size_bytes,
            Some(64 * 1024 * 1024 * 1024)
        );
        let mut raw = device_structure();
        raw[0x0C..0x0E].copy_from_slice(&0xFFFFu16.to_le_bytes());
        assert_eq!(parse_memory_device(&raw).unwrap().size_bytes, None);
    }

    #[test]
    fn malformed_structures_are_rejected() {
        assert_eq!(parse_memory_device(&[]), Err(DmiMemoryError::Truncated));
        assert_eq!(
            parse_memory_device(&[17, 1, 0, 0]),
            Err(DmiMemoryError::Truncated)
        );
        let mut wrong_type = device_structure();
        wrong_type[0] = 16;
        assert_eq!(
            parse_memory_device(&wrong_type),
            Err(DmiMemoryError::NotMemoryDevice)
        );
        let mut truncated = device_structure();
        truncated.truncate(10);
        assert_eq!(
            parse_memory_device(&truncated),
            Err(DmiMemoryError::Truncated)
        );
    }

    #[test]
    fn out_of_range_string_index_is_none() {
        let mut raw = device_structure();
        raw[0x10] = 40;
        assert_eq!(parse_memory_device(&raw).unwrap().slot, None);
    }

    #[test]
    fn fixture_entries_are_collected_and_missing_root_is_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let entries = dir.path().join("entries");
        std::fs::create_dir_all(entries.join("17-0")).unwrap();
        std::fs::write(entries.join("17-0/raw"), device_structure()).unwrap();
        let inventory = collect_memory_devices_from(&entries);
        assert_eq!(inventory.availability, Availability::Available);
        assert_eq!(inventory.devices.len(), 1);
        assert_eq!(
            inventory.devices[0].size_bytes,
            Some(16 * 1024 * 1024 * 1024)
        );

        let missing = collect_memory_devices_from(&dir.path().join("missing"));
        assert_eq!(missing.availability, Availability::Unsupported);
        assert!(missing.devices.is_empty());
    }

    #[test]
    fn permission_denied_is_distinguished_from_absent() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let entries = dir.path().join("entries");
        std::fs::create_dir_all(entries.join("17-0")).unwrap();
        let raw = entries.join("17-0/raw");
        std::fs::write(&raw, device_structure()).unwrap();
        std::fs::set_permissions(&raw, std::fs::Permissions::from_mode(0o000)).unwrap();
        let inventory = collect_memory_devices_from(&entries);
        let readable_as_this_user = std::fs::read(&raw).is_ok();
        std::fs::set_permissions(&raw, std::fs::Permissions::from_mode(0o600)).unwrap();
        if !readable_as_this_user {
            assert_eq!(inventory.availability, Availability::PermissionRestricted);
        }
    }
}
