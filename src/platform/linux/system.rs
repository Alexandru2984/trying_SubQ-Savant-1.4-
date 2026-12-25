//! Read-only platform inventory: DMI/firmware, OS release, boot mode,
//! virtualization/container detection and uptime.
//!
//! Serial numbers, machine IDs, hostnames and usernames are never read.

use std::collections::HashMap;

use crate::model::snapshot::{DmiInfo, OsInfo};
use crate::platform::linux::sysfs::read_attr;

/// Clean a device-derived string: drop control characters, collapse
/// whitespace and bound the length. These strings are untrusted input.
pub fn sanitize_text(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(256)
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Placeholder values firmware vendors put in DMI fields. They are treated as
/// unavailable rather than displayed as if they were a real model.
pub fn is_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "none"
            | "unknown"
            | "not specified"
            | "not available"
            | "default string"
            | "to be filled by o.e.m."
            | "system manufacturer"
            | "system product name"
            | "oem"
            | "n/a"
            | "invalid"
    ) || lower.starts_with("to be filled")
}

fn dmi_field(name: &str) -> Option<String> {
    let value = read_attr(format!("/sys/class/dmi/id/{name}"))
        .ok()
        .flatten()?;
    let value = sanitize_text(&value);
    (!value.is_empty() && !is_placeholder(&value)).then_some(value)
}

pub fn boot_mode() -> Option<String> {
    if std::path::Path::new("/sys/firmware/efi").exists() {
        Some("UEFI".to_string())
    } else {
        // Other architectures without UEFI have no BIOS at all.
        cfg!(any(target_arch = "x86", target_arch = "x86_64")).then(|| "Legacy BIOS".to_string())
    }
}

pub fn collect_dmi() -> DmiInfo {
    DmiInfo {
        system_vendor: dmi_field("sys_vendor"),
        system_model: dmi_field("product_name"),
        board_vendor: dmi_field("board_vendor"),
        board_name: dmi_field("board_name"),
        board_version: dmi_field("board_version"),
        bios_vendor: dmi_field("bios_vendor"),
        bios_version: dmi_field("bios_version"),
        bios_date: dmi_field("bios_date"),
        boot_mode: boot_mode(),
    }
}

/// Parse `/etc/os-release`-style key/value files.
pub fn parse_os_release(contents: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string();
        values.insert(key.trim().to_string(), value);
    }
    values
}

/// Identify known hypervisors from DMI strings or the CPU hypervisor flag.
/// Returns `None` when nothing reliable is known.
pub fn detect_virtualization(
    system_vendor: Option<&str>,
    product_name: Option<&str>,
    hypervisor_flag: bool,
) -> Option<String> {
    let haystack = format!(
        "{} {}",
        system_vendor.unwrap_or_default(),
        product_name.unwrap_or_default()
    )
    .to_ascii_lowercase();
    let known = [
        ("kvm", "KVM"),
        ("qemu", "QEMU"),
        ("virtualbox", "VirtualBox"),
        ("vmware", "VMware"),
        ("xen", "Xen"),
        ("hyper-v", "Hyper-V"),
        ("microsoft corporation virtual machine", "Hyper-V"),
        ("parallels", "Parallels"),
        ("bhyve", "bhyve"),
        ("bochs", "Bochs"),
    ];
    for (needle, name) in known {
        if haystack.contains(needle) {
            return Some(name.to_string());
        }
    }
    hypervisor_flag.then(|| "Hypervisor (type unknown)".to_string())
}

/// Best-effort container detection using well-known markers only.
pub fn detect_container() -> Option<String> {
    if std::path::Path::new("/.dockerenv").exists() {
        return Some("Docker".to_string());
    }
    if let Ok(marker) = std::fs::read_to_string("/run/systemd/container") {
        let marker = marker.trim();
        if !marker.is_empty() {
            return Some(marker.to_string());
        }
    }
    let cgroup = std::fs::read_to_string("/proc/1/cgroup").unwrap_or_default();
    for (needle, name) in [
        ("kubepods", "Kubernetes"),
        ("docker", "Docker"),
        ("lxc", "LXC"),
        ("podman", "Podman"),
    ] {
        if cgroup.contains(needle) {
            return Some(name.to_string());
        }
    }
    None
}

pub fn uptime_seconds() -> f64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|contents| {
            contents
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(0.0)
}

pub fn collect_os_info() -> OsInfo {
    let release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .map(|contents| parse_os_release(&contents))
        .unwrap_or_default();
    let kernel = read_attr("/proc/sys/kernel/osrelease").ok().flatten();
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let hypervisor_flag = cpuinfo
        .lines()
        .any(|line| line.starts_with("flags") || line.starts_with("Features"))
        && cpuinfo.contains("hypervisor");
    let dmi = collect_dmi();
    OsInfo {
        name: release.get("NAME").cloned(),
        version: release
            .get("VERSION_ID")
            .or_else(|| release.get("VERSION"))
            .cloned(),
        kernel,
        architecture: std::env::consts::ARCH.to_string(),
        // Targeted reads only; the environment is never dumped.
        desktop: std::env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .filter(|v| !v.is_empty()),
        session_type: std::env::var("XDG_SESSION_TYPE")
            .ok()
            .filter(|v| !v.is_empty()),
        virtualization: detect_virtualization(
            dmi.system_vendor.as_deref(),
            dmi.system_model.as_deref(),
            hypervisor_flag,
        ),
        container: detect_container(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_parsing_handles_quotes_and_comments() {
        let parsed =
            parse_os_release("NAME=\"Ubuntu\"\nVERSION_ID='26.04'\n# comment\nID=ubuntu\nEMPTY=\n");
        assert_eq!(parsed.get("NAME").unwrap(), "Ubuntu");
        assert_eq!(parsed.get("VERSION_ID").unwrap(), "26.04");
        assert_eq!(parsed.get("ID").unwrap(), "ubuntu");
        assert_eq!(parsed.get("EMPTY").unwrap(), "");
    }

    #[test]
    fn untrusted_strings_are_sanitized() {
        let dirty = "Bad\u{0}Name\nWith\tControls   and spaces";
        assert_eq!(sanitize_text(dirty), "Bad Name With Controls and spaces");
        let long = "x".repeat(10_000);
        assert_eq!(sanitize_text(&long).len(), 256);
    }

    #[test]
    fn placeholders_are_not_reported_as_hardware() {
        assert!(is_placeholder("To Be Filled By O.E.M."));
        assert!(is_placeholder("Default string"));
        assert!(!is_placeholder("ASUS ROG STRIX B650E-F GAMING WIFI"));
    }

    #[test]
    fn virtualization_detection_is_conservative() {
        assert_eq!(
            detect_virtualization(Some("QEMU"), Some("Standard PC"), false),
            Some("QEMU".to_string())
        );
        assert_eq!(
            detect_virtualization(
                Some("Microsoft Corporation"),
                Some("Virtual Machine"),
                false
            ),
            Some("Hyper-V".to_string())
        );
        assert_eq!(
            detect_virtualization(None, None, true),
            Some("Hypervisor (type unknown)".to_string())
        );
        assert_eq!(detect_virtualization(None, None, false), None);
    }
}
