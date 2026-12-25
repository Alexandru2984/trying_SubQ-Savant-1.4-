//! Storage inventory (`/sys/class/block`, sysinfo mounts) and activity
//! (`/proc/diskstats`).
//!
//! The kernel's diskstats sector counters are always in 512-byte units,
//! regardless of the device's logical or physical sector size. They are never
//! reinterpreted using a drive's sector size.
//!
//! Partitions and stacked virtual devices (device-mapper, MD, loop) are
//! inventoried but excluded from aggregate activity to avoid double counting
//! the same I/O at several layers.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use crate::model::snapshot::{DiskInfo, DiskKind, DiskSample, FilesystemInfo};
use crate::platform::linux::sysfs::{list_dir, read_attr, read_parse, read_text};

/// Fixed accounting unit of `/proc/diskstats` sector fields.
pub const DISKSTATS_SECTOR_BYTES: u64 = 512;

/// Cumulative kernel counters for one block device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskCounters {
    pub reads_completed: u64,
    pub sectors_read: u64,
    pub ms_reading: u64,
    pub writes_completed: u64,
    pub sectors_written: u64,
    pub ms_writing: u64,
    pub ios_in_progress: u64,
    pub ms_io: u64,
    pub weighted_ms_io: u64,
}

/// Parse `/proc/diskstats`.
///
/// Kernels have added trailing fields over time; the fixed prefix used here is
/// stable since Linux 2.6. Malformed lines are skipped.
pub fn parse_diskstats(contents: &str) -> BTreeMap<String, DiskCounters> {
    let mut devices = BTreeMap::new();
    for line in contents.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // major minor name + at least 11 counter fields
        if fields.len() < 14 {
            continue;
        }
        let Ok(counters) = fields[3..14]
            .iter()
            .map(|field| field.parse::<u64>())
            .collect::<Result<Vec<_>, _>>()
        else {
            continue;
        };
        devices.insert(
            fields[2].to_string(),
            DiskCounters {
                reads_completed: counters[0],
                sectors_read: counters[2],
                ms_reading: counters[3],
                writes_completed: counters[4],
                sectors_written: counters[6],
                ms_writing: counters[7],
                ios_in_progress: counters[8],
                ms_io: counters[9],
                weighted_ms_io: counters[10],
            },
        );
    }
    devices
}

/// Derived activity for one interval.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiskRates {
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
    pub read_iops: f64,
    pub write_iops: f64,
    pub utilization_percent: f64,
    pub average_latency_ms: Option<f64>,
}

/// Compute interval rates. Returns `None` on counter resets or a zero interval.
pub fn rates_between(
    previous: &DiskCounters,
    current: &DiskCounters,
    elapsed: Duration,
) -> Option<DiskRates> {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return None;
    }
    if current.reads_completed < previous.reads_completed
        || current.writes_completed < previous.writes_completed
        || current.sectors_read < previous.sectors_read
        || current.sectors_written < previous.sectors_written
        || current.ms_io < previous.ms_io
    {
        return None;
    }
    let read_sectors = current.sectors_read - previous.sectors_read;
    let write_sectors = current.sectors_written - previous.sectors_written;
    let read_ops = current.reads_completed - previous.reads_completed;
    let write_ops = current.writes_completed - previous.writes_completed;
    let busy_ms = current.ms_io - previous.ms_io;
    let operations = read_ops + write_ops;
    // Time spent by the requests themselves. Device busy time would divide the
    // latency by the number of requests served in parallel.
    let request_ms = current
        .ms_reading
        .checked_sub(previous.ms_reading)
        .zip(current.ms_writing.checked_sub(previous.ms_writing))
        .map(|(reading, writing)| reading + writing);
    let average_latency_ms = request_ms
        .filter(|_| operations > 0)
        .map(|spent| spent as f64 / operations as f64);
    Some(DiskRates {
        read_bytes_per_sec: read_sectors as f64 * DISKSTATS_SECTOR_BYTES as f64 / seconds,
        write_bytes_per_sec: write_sectors as f64 * DISKSTATS_SECTOR_BYTES as f64 / seconds,
        read_iops: read_ops as f64 / seconds,
        write_iops: write_ops as f64 / seconds,
        // Multiple in-flight requests can make ms_io exceed wall time.
        utilization_percent: (busy_ms as f64 / (seconds * 1000.0) * 100.0).clamp(0.0, 100.0),
        average_latency_ms,
    })
}

/// Classify a block device from sysfs.
pub fn classify(name: &str) -> DiskKind {
    let base = format!("/sys/class/block/{name}");
    if std::path::Path::new(&format!("{base}/partition")).exists() {
        return DiskKind::Partition;
    }
    if std::path::Path::new(&format!("{base}/dm")).exists() {
        return DiskKind::DeviceMapper;
    }
    if std::path::Path::new(&format!("{base}/md")).exists() {
        return DiskKind::SoftwareRaid;
    }
    if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") {
        return DiskKind::Loop;
    }
    if read_attr(format!("{base}/device/model"))
        .ok()
        .flatten()
        .is_some()
        || name.starts_with("nvme")
        || name.starts_with("sd")
        || name.starts_with("vd")
        || name.starts_with("hd")
    {
        DiskKind::Physical
    } else {
        DiskKind::Other
    }
}

/// Transport from the canonical sysfs path of a block device, for example
/// `/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host0/.../block/sda`.
fn transport_from_path(name: &str, path: &str) -> Option<String> {
    let numbered = |prefix: &str| {
        path.split('/').any(|part| {
            part.strip_prefix(prefix).is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
    };
    let transport = if name.starts_with("nvme") {
        "nvme"
    } else if numbered("usb") {
        "usb"
    } else if numbered("ata") {
        "sata"
    } else if numbered("virtio") {
        "virtio"
    } else if name.starts_with("sd") {
        "scsi"
    } else {
        return None;
    };
    Some(transport.to_string())
}

/// Kernel name of a mounted block device. Device-mapper volumes (LVM, LUKS)
/// are mounted through `/dev/mapper/<label>`, a link to `/dev/dm-N`.
fn block_name(device: &str) -> Option<String> {
    let path = std::path::Path::new(device);
    if !path.starts_with("/dev") {
        return None;
    }
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Some(resolved.file_name()?.to_string_lossy().into_owned())
}

/// Collect static storage inventory. `mounts` maps a mount-point list to each
/// block-device basename found in `/proc/mounts`.
pub fn collect_disks() -> Vec<DiskInfo> {
    let mounts: Vec<(String, String)> = read_mounts()
        .into_iter()
        .filter_map(|(device, mount)| Some((block_name(&device)?, mount)))
        .collect();
    let filesystems = filesystem_capacity();
    let mut disks = Vec::new();
    for name in list_dir("/sys/class/block") {
        let base = format!("/sys/class/block/{name}");
        let kind = classify(&name);
        let size_sectors: Option<u64> = read_parse(format!("{base}/size"));
        let mount_points = mounts
            .iter()
            .filter(|(device, _)| *device == name)
            .map(|(_, mount)| mount.clone())
            .collect::<Vec<_>>();
        let mut fs_infos = Vec::new();
        for mount in &mount_points {
            if let Some(capacity) = filesystems.get(mount) {
                fs_infos.push(FilesystemInfo {
                    mount_point: mount.clone(),
                    fs_type: Some(capacity.fs_type.clone()),
                    total_bytes: Some(capacity.total),
                    available_bytes: Some(capacity.available),
                    inodes_total: capacity.inodes_total,
                    inodes_free: capacity.inodes_free,
                });
            }
        }
        disks.push(DiskInfo {
            name: name.clone(),
            kind,
            model: read_attr(format!("{base}/device/model")).ok().flatten(),
            vendor: read_attr(format!("{base}/device/vendor")).ok().flatten(),
            firmware: read_attr(format!("{base}/device/rev")).ok().flatten(),
            size_bytes: size_sectors.map(|sectors| sectors * 512),
            transport: std::fs::canonicalize(&base)
                .ok()
                .and_then(|path| transport_from_path(&name, &path.to_string_lossy())),
            logical_block_size: read_parse(format!("{base}/queue/logical_block_size")),
            physical_block_size: read_parse(format!("{base}/queue/physical_block_size")),
            rotational: read_parse::<u64>(format!("{base}/queue/rotational"))
                .map(|value| value != 0),
            read_only: read_parse::<u64>(format!("{base}/ro")).map(|value| value != 0),
            removable: read_parse::<u64>(format!("{base}/removable")).map(|value| value != 0),
            mount_points,
            filesystems: fs_infos,
        });
    }
    disks.sort_by(|a, b| a.name.cmp(&b.name));
    disks
}

/// Read `/proc/mounts` into `(device, mount point)` pairs.
pub fn read_mounts() -> Vec<(String, String)> {
    let Ok(contents) = read_text("/proc/mounts") else {
        return Vec::new();
    };
    contents
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let device = fields.next()?;
            let mount = fields.next()?;
            Some((device.to_string(), unescape_mount(mount)))
        })
        .collect()
}

fn unescape_mount(text: &str) -> String {
    text.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\134", "\\")
}

fn statvfs_inodes(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;

    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a valid NUL-terminated string, and `stats` points to
    // writable, correctly aligned storage for exactly one `statvfs`.
    let result = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    // SAFETY: statvfs returned success and initialized the structure.
    let stats = unsafe { stats.assume_init() };
    Some((stats.f_files, stats.f_ffree))
}

struct FilesystemCapacity {
    fs_type: String,
    total: u64,
    available: u64,
    inodes_total: Option<u64>,
    inodes_free: Option<u64>,
}

fn filesystem_capacity() -> HashMap<String, FilesystemCapacity> {
    let mut map = HashMap::new();
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() else {
        return map;
    };
    for disk in &disks {
        let (inodes_total, inodes_free) = statvfs_inodes(disk.mount_point())
            .map(|(total, free)| (Some(total), Some(free)))
            .unwrap_or((None, None));
        map.insert(
            disk.mount_point().to_string_lossy().to_string(),
            FilesystemCapacity {
                fs_type: disk.file_system().to_string_lossy().to_string(),
                total: disk.total_space(),
                available: disk.available_space(),
                inodes_total,
                inodes_free,
            },
        );
    }
    map
}

/// Stateful storage activity collector for whole physical devices.
#[derive(Debug)]
pub struct DiskCollector {
    previous: HashMap<String, DiskCounters>,
    devices: Vec<String>,
    samples_since_discovery: u32,
}

impl Default for DiskCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl DiskCollector {
    pub fn new() -> Self {
        let devices = physical_device_names();
        Self {
            previous: HashMap::new(),
            devices,
            samples_since_discovery: 0,
        }
    }

    fn rediscover(&mut self) {
        self.devices = physical_device_names();
        let current = self.devices.clone();
        self.previous.retain(|name, _| current.contains(name));
    }

    pub fn sample(&mut self, elapsed: Duration) -> Vec<DiskSample> {
        self.samples_since_discovery += 1;
        if self.samples_since_discovery >= 30 {
            self.samples_since_discovery = 0;
            self.rediscover();
        }
        let counters = std::fs::read_to_string("/proc/diskstats")
            .map(|contents| parse_diskstats(&contents))
            .unwrap_or_default();
        let mut samples = Vec::new();
        for name in &self.devices {
            let Some(current) = counters.get(name).copied() else {
                continue;
            };
            let rates = self
                .previous
                .get(name)
                .and_then(|previous| rates_between(previous, &current, elapsed));
            self.previous.insert(name.clone(), current);
            samples.push(DiskSample {
                name: name.clone(),
                read_bytes_per_sec: rates.map(|r| r.read_bytes_per_sec),
                write_bytes_per_sec: rates.map(|r| r.write_bytes_per_sec),
                read_iops: rates.map(|r| r.read_iops),
                write_iops: rates.map(|r| r.write_iops),
                utilization_percent: rates.map(|r| r.utilization_percent),
                average_latency_ms: rates.and_then(|r| r.average_latency_ms),
                queue_depth: Some(current.ios_in_progress),
                read_bytes_total: Some(current.sectors_read * DISKSTATS_SECTOR_BYTES),
                write_bytes_total: Some(current.sectors_written * DISKSTATS_SECTOR_BYTES),
            });
        }
        samples
    }
}

fn physical_device_names() -> Vec<String> {
    let mut names = list_dir("/sys/class/block")
        .into_iter()
        .filter(|name| matches!(classify(name), DiskKind::Physical))
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISKSTATS: &str = "\
 259       0 nvme0n1 1000 0 80000 500 2000 0 160000 900 2 1400 1400
 259       1 nvme0n1p1 500 0 40000 200 1000 0 80000 400 0 600 600
   7       0 loop0 5 0 40 1 0 0 0 0 0 1 1
";

    #[test]
    fn parses_fixed_field_layout() {
        let parsed = parse_diskstats(DISKSTATS);
        let nvme = parsed.get("nvme0n1").unwrap();
        assert_eq!(nvme.reads_completed, 1000);
        assert_eq!(nvme.sectors_read, 80_000);
        assert_eq!(nvme.writes_completed, 2000);
        assert_eq!(nvme.sectors_written, 160_000);
        assert_eq!(nvme.ios_in_progress, 2);
        assert_eq!(nvme.ms_io, 1400);
        assert_eq!(parsed.len(), 3);
    }

    #[test]
    fn sectors_are_always_512_byte_units() {
        let parsed = parse_diskstats(DISKSTATS);
        let prev = parsed.get("nvme0n1").unwrap();
        let mut cur = *prev;
        cur.sectors_read += 2048;
        let rates = rates_between(prev, &cur, Duration::from_secs(1)).unwrap();
        assert_eq!(rates.read_bytes_per_sec, 2048.0 * 512.0);
        // Not 2048 * 4096, even on a 4K-native drive.
        assert_ne!(rates.read_bytes_per_sec, 2048.0 * 4096.0);
    }

    #[test]
    fn rates_and_latency() {
        let parsed = parse_diskstats(DISKSTATS);
        let prev = parsed.get("nvme0n1").unwrap();
        let mut cur = *prev;
        cur.reads_completed += 100;
        cur.writes_completed += 100;
        cur.ms_reading += 100;
        cur.ms_writing += 300;
        cur.ms_io += 400;
        let rates = rates_between(prev, &cur, Duration::from_secs(2)).unwrap();
        assert_eq!(rates.read_iops, 50.0);
        assert_eq!(rates.write_iops, 50.0);
        assert_eq!(rates.average_latency_ms, Some(2.0));
        assert_eq!(rates.utilization_percent, 20.0);
    }

    #[test]
    fn latency_is_not_hidden_by_parallel_requests() {
        let current = DiskCounters {
            reads_completed: 100,
            ms_reading: 1_000,
            ms_io: 100,
            ..Default::default()
        };
        let rates = rates_between(&Default::default(), &current, Duration::from_secs(1)).unwrap();
        assert_eq!(rates.average_latency_ms, Some(10.0));
        // The kernel keeps these times in 32 bits; a wrap has no valid latency.
        let wrapped = DiskCounters {
            reads_completed: 200,
            ms_reading: 5,
            ms_io: 200,
            ..Default::default()
        };
        let rates = rates_between(&current, &wrapped, Duration::from_secs(1)).unwrap();
        assert_eq!(rates.average_latency_ms, None);
    }

    #[test]
    fn malformed_counters_are_skipped() {
        assert!(parse_diskstats("8 0 sda 1 0 x 5 2 0 16 9 0 1 1\n").is_empty());
    }

    #[test]
    fn transport_comes_from_the_device_path() {
        for (name, path, transport) in [
            (
                "nvme0n1",
                "/sys/devices/pci0000:00/nvme/nvme0/nvme0n1",
                Some("nvme"),
            ),
            (
                "sda",
                "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host0/target0:0:0/0:0:0:0/block/sda",
                Some("usb"),
            ),
            (
                "sdb",
                "/sys/devices/pci0000:00/0000:00:17.0/ata1/host1/target1:0:0/1:0:0:0/block/sdb",
                Some("sata"),
            ),
            (
                "vda",
                "/sys/devices/pci0000:00/0000:00:05.0/virtio2/block/vda",
                Some("virtio"),
            ),
            (
                "sdc",
                "/sys/devices/pci0000:00/0000:01:00.0/host2/block/sdc",
                Some("scsi"),
            ),
            ("loop0", "/sys/devices/virtual/block/loop0", None),
        ] {
            assert_eq!(
                transport_from_path(name, path).as_deref(),
                transport,
                "{path}"
            );
        }
    }

    #[test]
    fn only_block_devices_have_a_block_name() {
        assert_eq!(block_name("tmpfs"), None);
        assert_eq!(block_name("server:/export/sda"), None);
        assert_eq!(
            block_name("/dev/hs-missing0").as_deref(),
            Some("hs-missing0")
        );
    }

    #[test]
    fn counter_reset_and_zero_interval_are_rejected() {
        let counters = DiskCounters {
            reads_completed: 100,
            sectors_read: 100,
            ms_io: 50,
            ..Default::default()
        };
        let reset = DiskCounters {
            reads_completed: 10,
            sectors_read: 10,
            ms_io: 5,
            ..Default::default()
        };
        assert!(rates_between(&counters, &reset, Duration::from_secs(1)).is_none());
        assert!(rates_between(&counters, &counters, Duration::ZERO).is_none());
    }

    #[test]
    fn utilization_is_bounded() {
        let prev = DiskCounters::default();
        let cur = DiskCounters {
            reads_completed: 10,
            ms_io: 5000,
            ..Default::default()
        };
        let rates = rates_between(&prev, &cur, Duration::from_secs(1)).unwrap();
        assert_eq!(rates.utilization_percent, 100.0);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        assert!(parse_diskstats("").is_empty());
        assert!(parse_diskstats("259 0 nvme0n1 1 2 3").is_empty());
        assert_eq!(parse_diskstats("garbage\n").len(), 0);
    }

    #[test]
    fn statvfs_reports_inode_capacity_for_a_real_directory() {
        let dir = tempfile::tempdir().unwrap();
        let (total, free) = statvfs_inodes(dir.path()).expect("statvfs");
        assert!(total > 0);
        assert!(free <= total);
        assert!(statvfs_inodes(&dir.path().join("missing")).is_none());
    }

    #[test]
    fn mount_unescaping() {
        assert_eq!(unescape_mount("/run/media/a\\040b"), "/run/media/a b");
    }
}
