//! Read-only EDAC memory-error counters.
//!
//! EDAC exposes memory-controller and DIMM counters under sysfs. Controller and
//! DIMM rows overlap, so they are reported separately and never summed into a
//! "total" by this module. Absence of EDAC means ECC is unsupported or not
//! exposed, never that there were zero errors.

use std::path::Path;

use crate::model::Availability;
use crate::model::snapshot::MemoryErrorSample;
use crate::platform::linux::sysfs::{list_dir, read_attr};

fn read_counter(path: &Path) -> (Option<u64>, Availability) {
    match read_attr(path) {
        Ok(Some(text)) => match text.trim().parse::<u64>() {
            Ok(value) => (Some(value), Availability::Available),
            Err(_) => (None, Availability::InvalidReading),
        },
        Ok(None) => (None, Availability::NotSampled),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            (None, Availability::PermissionRestricted)
        }
        Err(_) => (None, Availability::TemporarilyUnavailable),
    }
}

fn combine(first: Availability, second: Availability) -> Availability {
    if first == Availability::PermissionRestricted || second == Availability::PermissionRestricted {
        Availability::PermissionRestricted
    } else if first == Availability::Available || second == Availability::Available {
        Availability::Available
    } else if first == Availability::InvalidReading || second == Availability::InvalidReading {
        Availability::InvalidReading
    } else if first == Availability::TemporarilyUnavailable
        || second == Availability::TemporarilyUnavailable
    {
        Availability::TemporarilyUnavailable
    } else {
        Availability::NotSampled
    }
}

fn optional_attr(path: &Path) -> Option<String> {
    read_attr(path)
        .ok()
        .flatten()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Collect EDAC rows from an explicit root (fixture-friendly).
pub fn collect_edac_from(root: &Path) -> Vec<MemoryErrorSample> {
    if !root.exists() {
        return Vec::new();
    }
    let mut entries = list_dir(root);
    entries.sort();
    let mut samples = Vec::new();
    for controller in entries
        .into_iter()
        .filter(|entry| entry.starts_with("mc") && entry[2..].chars().all(|c| c.is_ascii_digit()))
    {
        let dir = root.join(&controller);
        let (ce, ce_state) = read_counter(&dir.join("ce_count"));
        let (ue, ue_state) = read_counter(&dir.join("ue_count"));
        let availability = combine(ce_state, ue_state);
        if ce.is_some() || ue.is_some() || availability != Availability::NotSampled {
            samples.push(MemoryErrorSample {
                controller: controller.clone(),
                dimm: None,
                label: None,
                location: None,
                memory_type: None,
                corrected_errors: ce,
                uncorrected_errors: ue,
                availability,
                source: dir.display().to_string(),
            });
        }

        let mut dimms = list_dir(&dir);
        dimms.sort();
        for dimm in dimms.into_iter().filter(|entry| entry.starts_with("dimm")) {
            let dimm_dir = dir.join(&dimm);
            let (ce, ce_state) = read_counter(&dimm_dir.join("dimm_ce_count"));
            let (ue, ue_state) = read_counter(&dimm_dir.join("dimm_ue_count"));
            let availability = combine(ce_state, ue_state);
            let label = optional_attr(&dimm_dir.join("dimm_label"));
            let location = optional_attr(&dimm_dir.join("dimm_location"));
            let memory_type = optional_attr(&dimm_dir.join("dimm_mem_type"));
            if ce.is_none()
                && ue.is_none()
                && label.is_none()
                && location.is_none()
                && memory_type.is_none()
            {
                continue;
            }
            samples.push(MemoryErrorSample {
                controller: controller.clone(),
                dimm: Some(dimm),
                label,
                location,
                memory_type,
                corrected_errors: ce,
                uncorrected_errors: ue,
                availability,
                source: dimm_dir.display().to_string(),
            });
        }
    }
    samples
}

/// Collect from the standard EDAC root.
pub fn collect_edac() -> Vec<MemoryErrorSample> {
    collect_edac_from(Path::new("/sys/devices/system/edac/mc"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, value) in files {
            let path = dir.path().join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, value).unwrap();
        }
        dir
    }

    #[test]
    fn controller_and_dimm_rows_are_separate() {
        let dir = fixture(&[
            ("mc0/ce_count", "3\n"),
            ("mc0/ue_count", "1\n"),
            ("mc0/dimm0/dimm_ce_count", "2\n"),
            ("mc0/dimm0/dimm_ue_count", "0\n"),
            ("mc0/dimm0/dimm_label", "DIMM_A1\n"),
            ("mc0/dimm0/dimm_location", "ChannelA-DIMM0\n"),
            ("mc0/dimm0/dimm_mem_type", "Unbuffered-DDR4\n"),
        ]);
        let samples = collect_edac_from(dir.path());
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].controller, "mc0");
        assert_eq!(samples[0].corrected_errors, Some(3));
        assert_eq!(samples[0].uncorrected_errors, Some(1));
        assert_eq!(samples[1].dimm.as_deref(), Some("dimm0"));
        assert_eq!(samples[1].label.as_deref(), Some("DIMM_A1"));
        assert_eq!(samples[1].location.as_deref(), Some("ChannelA-DIMM0"));
        assert_eq!(samples[1].corrected_errors, Some(2));
        assert_eq!(samples[1].identifier(), "mc0:dimm0");
    }

    #[test]
    fn missing_edac_is_empty_not_zero() {
        let dir = tempfile::tempdir().unwrap();
        assert!(collect_edac_from(&dir.path().join("missing")).is_empty());
        assert!(collect_edac_from(dir.path()).is_empty());
    }

    #[test]
    fn malformed_counters_are_invalid_not_zero() {
        let dir = fixture(&[("mc0/ce_count", "not-a-number\n")]);
        let samples = collect_edac_from(dir.path());
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].corrected_errors, None);
        assert_eq!(samples[0].availability, Availability::InvalidReading);
    }
}
