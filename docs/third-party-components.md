# Third-party components

HardwareScope uses open-source Rust crates. No proprietary binaries, vendor SDKs, icon packs
or font files are redistributed in this repository.

## Direct dependencies

| Component | Version | License | Use |
| --- | --- | --- | --- |
| gpui | 0.3.0 | Apache-2.0 | Native GPU-accelerated UI |
| gpui_platform | 0.3.0 | Apache-2.0 | Wayland/X11 windowing backend |
| sysinfo | 0.40.5 | MIT | Mounted-filesystem capacity enumeration |
| serde | 1.0 | MIT OR Apache-2.0 | Serialization |
| serde_json | 1.0 | MIT OR Apache-2.0 | Settings, exports |
| thiserror | 2.0 | MIT OR Apache-2.0 | Typed errors |
| clap | 4.6 | MIT OR Apache-2.0 | Headless CLI |
| tracing | 0.1 | MIT | Structured logs |
| tracing-subscriber | 0.3 | MIT | Log filtering/formatting |
| csv | 1.4 | Unlicense/MIT | CSV export |
| directories | 6.0 | MIT OR Apache-2.0 | XDG profile paths |
| rusqlite | 0.44 | MIT | Local SQLite history (bundled SQLite) |
| nvml-wrapper | 0.13 | MIT OR Apache-2.0 | NVIDIA read-only telemetry |
| libc | 0.2 | MIT OR Apache-2.0 | `sysconf(_SC_PAGESIZE)` and profile `flock` |
| zstd | 0.14 | BSD-3-Clause | Zstandard compression benchmark |
| zstd-sys | 2.2 | BSD-3-Clause AND BSD-2-Clause | Bundled Zstandard C library (benchmark) |
| sha2 | 0.10 | MIT OR Apache-2.0 | SHA-256 benchmark workload |
| tempfile | 3.x | MIT OR Apache-2.0 | Test fixtures only |

The complete transitive dependency inventory and exact versions are recorded in `Cargo.lock`.

## Runtime components not distributed here

- **GPUI / Vulkan driver**: rendering uses the system's Vulkan implementation and GPU driver.
- **NVML** (`libnvidia-ml.so`): loaded at runtime from the installed NVIDIA driver when present.
  It is never bundled. NVIDIA's driver license governs it.
- **Fonts**: resolved at runtime from installed system fonts (for example Lato, DejaVu Sans,
  JetBrains Mono). No font file is copied into this repository.
- **Icons**: the interface uses original typographic markers and GPUI primitives; no icon pack
  is included.

## SQLite

`rusqlite` is built with the bundled SQLite amalgamation. SQLite is in the public domain.
See the `libsqlite3-sys` package for the exact version and notices.

## Licensing status of HardwareScope itself

The project license decision is **pending**. This repository contains no `LICENSE` file and
`Cargo.toml` declares no project license, so no license is granted for HardwareScope's own code
by default. Third-party components keep their own licenses; this document does not alter them.
