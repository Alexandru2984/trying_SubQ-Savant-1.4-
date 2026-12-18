//! Linux collectors backed by `/proc`, `/sys` and documented read-only interfaces.

pub mod battery;
pub mod cgroup;
pub mod cpu;
pub mod cpu_diag;
pub mod direct_io;
pub mod disk;
pub mod dmi_memory;
pub mod edac;
pub mod gpu;
pub mod hotplug;
pub mod memory;
pub mod network;
pub mod pci;
pub mod powercap;
pub mod process;
pub mod sensors;
pub mod smart;
pub mod storage_controllers;
pub mod sysfs;
pub mod system;
pub mod usb;

/// Kernel page size in bytes, used to convert `/proc` page counters.
///
/// `sysconf` is thread-safe and has no memory-safety preconditions; the
/// fallback of 4096 covers platforms where the query fails.
pub fn page_size() -> u64 {
    // SAFETY: `sysconf` does not dereference pointers and is safe to call
    // concurrently. A non-positive result is handled explicitly.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size > 0 { size as u64 } else { 4096 }
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_size_is_a_sane_power_of_two() {
        let size = super::page_size();
        assert!(
            size >= 4096 && size.is_power_of_two(),
            "unexpected page size {size}"
        );
    }
}
