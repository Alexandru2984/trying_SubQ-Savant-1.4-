//! Read-only ACPI/SMBIOS metadata collection for exchange exports.
//!
//! Only documented sysfs interfaces are read. Table bytes are inspected for
//! length and checksum validity but are never exported. SMBIOS strings are
//! counted and discarded, because they routinely contain serial numbers,
//! UUIDs and asset tags; only structure type, name and length are exported.
//! Missing or permission-restricted interfaces remain explicit.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Maximum ACPI tables exported.
pub const MAX_ACPI_TABLES: usize = 128;
/// Maximum bytes read from one ACPI table.
pub const MAX_ACPI_TABLE_BYTES: u64 = 1024 * 1024;
/// Maximum total ACPI bytes read.
pub const MAX_ACPI_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum SMBIOS table bytes.
pub const MAX_SMBIOS_BYTES: usize = 1024 * 1024;
/// Maximum SMBIOS structures.
pub const MAX_SMBIOS_STRUCTURES: usize = 256;

/// One ACPI table observation (metadata only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpiTableObservation {
    pub signature: String,
    pub length: u64,
    #[serde(rename = "checksumValid")]
    pub checksum_valid: bool,
    pub source: String,
}

/// One SMBIOS structure observation (no strings or values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbiosStructureObservation {
    #[serde(rename = "type")]
    pub structure_type: u8,
    #[serde(rename = "typeName")]
    pub type_name: String,
    pub length: u8,
    /// Number of strings present; the strings themselves are redacted.
    pub string_count: u32,
    pub strings: Vec<String>,
}

/// Collected metadata with explicit availability notes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirmwareMetadata {
    pub acpi_tables: Vec<AcpiTableObservation>,
    pub acpi_note: Option<String>,
    pub smbios_structures: Vec<SmbiosStructureObservation>,
    pub smbios_note: Option<String>,
}

impl FirmwareMetadata {
    pub fn acpi_available(&self) -> bool {
        !self.acpi_tables.is_empty()
    }

    pub fn smbios_available(&self) -> bool {
        !self.smbios_structures.is_empty()
    }
}

/// Collect from the documented Linux sysfs paths.
pub fn collect() -> FirmwareMetadata {
    let acpi = acpi_tables_from(Path::new("/sys/firmware/acpi/tables"));
    let smbios = smbios_structures_from(Path::new("/sys/firmware/dmi/tables/DMI"));
    FirmwareMetadata {
        acpi_tables: acpi.0,
        acpi_note: acpi.1,
        smbios_structures: smbios.0,
        smbios_note: smbios.1,
    }
}

/// Read ACPI table headers from a tables directory.
pub fn acpi_tables_from(root: &Path) -> (Vec<AcpiTableObservation>, Option<String>) {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            return (
                Vec::new(),
                Some(format!(
                    "ACPI tables are unavailable at {}: {error}",
                    root.display()
                )),
            );
        }
    };
    let mut names: Vec<_> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            // ACPI table files are exactly four characters (plus optional
            // instance digits in some kernels); keep only safe names.
            if name.len() >= 4
                && name.as_bytes().get(..4).is_some_and(|signature| {
                    signature
                        .iter()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                })
                && entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false)
            {
                Some((name, entry.path()))
            } else {
                None
            }
        })
        .collect();
    names.sort();
    let mut tables = Vec::new();
    let mut total = 0u64;
    let mut permission_restricted = false;
    for (name, path) in names.into_iter().take(MAX_ACPI_TABLES) {
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let length = metadata.len();
        if length == 0
            || length > MAX_ACPI_TABLE_BYTES
            || total.saturating_add(length) > MAX_ACPI_TOTAL_BYTES
        {
            continue;
        }
        let bytes = match crate::file_io::read_regular(&path, length) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                permission_restricted = true;
                continue;
            }
            Err(_) => continue,
        };
        total = total.saturating_add(bytes.len() as u64);
        let checksum_valid = bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) == 0;
        tables.push(AcpiTableObservation {
            signature: name.chars().take(4).collect(),
            length: bytes.len() as u64,
            checksum_valid,
            source: "sysfs.acpi.tables".into(),
        });
    }
    let note = if tables.is_empty() {
        if permission_restricted {
            Some(
                "ACPI tables exist but reading them is permission-restricted for this user.".into(),
            )
        } else {
            Some("No readable ACPI tables were found.".into())
        }
    } else {
        None
    };
    (tables, note)
}

/// Parse a raw SMBIOS table into redacted structure metadata.
pub fn smbios_structures_from(dmi: &Path) -> (Vec<SmbiosStructureObservation>, Option<String>) {
    let bytes = match crate::file_io::read_prefix(dmi, MAX_SMBIOS_BYTES as u64 + 1) {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                Vec::new(),
                Some(format!(
                    "SMBIOS table is unavailable at {}: {error}",
                    dmi.display()
                )),
            );
        }
    };
    if bytes.len() > MAX_SMBIOS_BYTES {
        return (
            Vec::new(),
            Some("SMBIOS table exceeds the size limit.".into()),
        );
    }
    let mut structures = Vec::new();
    let mut position = 0usize;
    while position + 4 <= bytes.len() && structures.len() < MAX_SMBIOS_STRUCTURES {
        let structure_type = bytes[position];
        let length = bytes[position + 1] as usize;
        if length < 4 || position + length > bytes.len() {
            break;
        }
        // Count strings after the formatted section, stopping at the
        // double-NUL terminator, then discard their contents.
        let mut cursor = position + length;
        let mut string_count = 0u32;
        if cursor < bytes.len() && bytes[cursor] != 0 {
            loop {
                let Some(end) = bytes[cursor..].iter().position(|byte| *byte == 0) else {
                    cursor = bytes.len();
                    break;
                };
                string_count = string_count.saturating_add(1);
                cursor += end + 1;
                if cursor >= bytes.len() || bytes[cursor] == 0 {
                    break;
                }
            }
        }
        if cursor < bytes.len() && bytes[cursor] == 0 {
            cursor += 1;
        }
        structures.push(SmbiosStructureObservation {
            structure_type,
            type_name: smbios_type_name(structure_type).to_string(),
            length: length as u8,
            string_count,
            // Strings can contain serial numbers and UUIDs; never export them.
            strings: Vec::new(),
        });
        position = cursor;
        if structure_type == 127 {
            break;
        }
    }
    let note = if structures.is_empty() {
        Some("No SMBIOS structures could be parsed.".into())
    } else {
        None
    };
    (structures, note)
}

/// Stable SMBIOS structure type name for common types.
pub fn smbios_type_name(structure_type: u8) -> &'static str {
    match structure_type {
        0 => "BIOS Information",
        1 => "System Information",
        2 => "Baseboard Information",
        3 => "Chassis Information",
        4 => "Processor Information",
        7 => "Cache Information",
        8 => "Port Connector Information",
        9 => "System Slots",
        11 => "OEM Strings",
        12 => "System Configuration Options",
        13 => "BIOS Language Information",
        16 => "Physical Memory Array",
        17 => "Memory Device",
        19 => "Memory Array Mapped Address",
        32 => "System Boot Information",
        127 => "End Of Table",
        _ => "Unknown Structure",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn acpi_table(signature: &str, body: &[u8]) -> Vec<u8> {
        // Minimal table: 4-byte signature, 4-byte length, then body with a
        // checksum that makes the byte sum zero.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(signature.as_bytes());
        bytes.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        bytes.extend_from_slice(body);
        let sum = bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        bytes.push(0u8.wrapping_sub(sum));
        bytes
    }

    #[test]
    fn acpi_metadata_is_bounded_and_checksummed() {
        let directory = TempDir::new().unwrap();
        std::fs::write(
            directory.path().join("FACP"),
            acpi_table("FACP", &[1, 2, 3]),
        )
        .unwrap();
        std::fs::write(directory.path().join("SSDT"), acpi_table("SSDT", &[4])).unwrap();
        // Non-table entries and oversized files are ignored.
        std::fs::write(directory.path().join("data"), b"not a table").unwrap();
        let (tables, note) = acpi_tables_from(directory.path());
        assert_eq!(tables.len(), 2, "{note:?}");
        assert!(tables.iter().all(|table| table.checksum_valid));
        assert_eq!(tables[0].signature, "FACP");
        assert_eq!(tables[0].source, "sysfs.acpi.tables");
    }

    #[test]
    fn missing_acpi_is_an_explicit_note() {
        let (tables, note) = acpi_tables_from(Path::new("/definitely/not/here"));
        assert!(tables.is_empty());
        assert!(note.unwrap().contains("unavailable"));
    }

    #[test]
    fn smbios_strings_are_counted_but_never_exported() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("DMI");
        // Type 1, length 8, handle, then two strings, then double NUL.
        let mut bytes = vec![1u8, 8, 0, 0, 0, 0, 0, 0];
        bytes.extend_from_slice(b"SERIAL-SECRET\0UUID-SECRET\0\0");
        // Type 127 end-of-table.
        bytes.extend_from_slice(&[127u8, 4, 0, 0, 0, 0]);
        std::fs::write(&path, &bytes).unwrap();
        let (structures, note) = smbios_structures_from(&path);
        assert_eq!(note, None);
        assert_eq!(structures.len(), 2);
        assert_eq!(structures[0].structure_type, 1);
        assert_eq!(structures[0].type_name, "System Information");
        assert_eq!(structures[0].string_count, 2);
        assert!(structures[0].strings.is_empty());
        let text = serde_json::to_string(&structures).unwrap();
        assert!(!text.contains("SERIAL-SECRET"));
        assert!(!text.contains("UUID-SECRET"));
    }

    #[test]
    fn malformed_smbios_is_rejected_without_panicking() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("DMI");
        std::fs::write(&path, [1u8, 200, 0, 0]).unwrap();
        let (structures, note) = smbios_structures_from(&path);
        assert!(structures.is_empty());
        assert!(note.is_some());
    }

    #[test]
    fn common_type_names_are_stable() {
        assert_eq!(smbios_type_name(0), "BIOS Information");
        assert_eq!(smbios_type_name(17), "Memory Device");
        assert_eq!(smbios_type_name(200), "Unknown Structure");
    }
}
