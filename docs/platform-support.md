# Platform support

## Linux (supported)

HardwareScope targets modern Linux on Wayland or X11. The verified development environment is:

| Item | Value |
| --- | --- |
| Distribution | Ubuntu 26.04.1 LTS |
| Desktop | GNOME |
| Session | Wayland (`wayland-0`, X11 available through XWayland) |
| Kernel | 7.0.0-48-generic |
| Architecture | x86_64 |
| Rust | 1.100.0 (pinned) |
| GPUI | 0.3.0 |

Real hardware used for verification: AMD Ryzen 9 9955HX (16 cores / 32 logical processors),
30 GiB RAM, AMD integrated GPU plus an NVIDIA discrete GPU, two NVMe drives, Wi-Fi and
Ethernet interfaces, one battery. Other machines may expose different interfaces.

### Kernel interfaces used

`/proc/stat`, `/proc/cpuinfo`, `/proc/meminfo`, `/proc/vmstat`, `/proc/pressure/memory`,
`/proc/diskstats`, `/proc/net/dev`, `/proc/loadavg`, `/proc/uptime`, `/proc/mounts`,
`/proc/<pid>/stat`, `/proc/<pid>/io`, `/proc/sys/kernel/osrelease`, `/etc/os-release`,
`/sys/devices/system/cpu/*`, `/sys/class/hwmon/*`, `/sys/class/thermal/*`, `/sys/class/drm/*`,
`/sys/class/power_supply/*`, `/sys/class/powercap/*`, `/sys/class/block/*`, `/sys/class/net/*`,
`/sys/class/dmi/id/*`, `/sys/bus/pci/devices/*`, `/sys/bus/usb/devices/*`,
`/sys/devices/system/cpu/{topology,cpuidle,thermal_throttle,vulnerabilities}/*`,
`/sys/class/thermal/thermal_zone*/trip_point_*`, plus NVML through `libnvidia-ml.so` and, for
manual health queries, `smartctl`/`nvme` when installed.

Missing files are handled as `unsupported`; permission errors as `permission_restricted`;
devices that disappear are reported as disconnected rather than crashing the sampler.

### Vendor support matrix

| Vendor | Inventory | Telemetry | Verification |
| --- | --- | --- | --- |
| AMD CPU | Yes | Yes (`k10temp`, cpufreq) | Real hardware |
| Intel CPU | Yes | Yes (`coretemp`, cpufreq) | Fixture only |
| AMD GPU | Yes | Yes (`amdgpu` hwmon/sysfs) | Real hardware |
| Intel GPU | Yes | `i915`/`xe` hwmon where exposed | Not verified on hardware |
| NVIDIA GPU | Yes | NVML when awake | Real hardware (conservative policy) |
| NVMe | Yes | diskstats, SMART (manual) | Real hardware |
| SATA/USB storage | Yes | diskstats, SMART (manual) | Fixture/generic |
| Battery/AC | Yes | Yes | Real hardware |
| CPU idle states | Kernel cpuidle | Residency deltas | Real hardware (AMD) |
| Thermal throttle counters | Intel `thermal_throttle` | Counter deltas | Unsupported on the verified AMD laptop |
| CPU vulnerability status | Kernel `vulnerabilities/*` | Informational | Real hardware |
| Desktop notifications | GPUI system notification API | Opt-in | Depends on the desktop notification service |
| Virtual machines | Detected via DMI/CPU flag | Generic | Fixture only |

VM and container environments are detected conservatively; hardware information in a VM is
whatever the hypervisor exposes.

## Windows, macOS and FreeBSD (not implemented)

GPUI itself supports several platforms, but HardwareScope has only Linux collectors. No other
platform is claimed. Platform-neutral models and UI code are kept separate from
`src/platform/linux` so future ports do not require rewriting the interface, but no Windows,
macOS or FreeBSD collector exists in 0.3.0.
