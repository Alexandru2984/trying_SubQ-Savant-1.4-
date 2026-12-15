# Roadmap

The 0.1.0 release prioritizes monitoring correctness, a coherent native interface and honest
availability reporting. The following items are deliberately deferred.

## Near term

- **SMART/NVMe health**: read-only `smartctl -j`/`nvme smart-log` integration behind an explicit
  action, with timeout, bounded output, conservative polling and no elevation. Health fields
  (percentage used, spare, media errors, power-on hours) would appear on the Storage page.
- **PCI and USB inventory**: targeted `/sys/bus/pci/devices` and `/sys/bus/usb/devices` listing
  with class names, drivers and no serial numbers.
- **Native directory picker** for storage benchmarks and report/export destinations.
- **Per-partition activity view** with an explicit warning about overlapping layers.
- **Sensor groups** that collapse/expand per chip, plus pinning of individual sensors.

## Medium term

- GPU benchmark with a documented, controlled workload and defensible measurement methodology
  (no arbitrary animation frame rate).
- Recording browser with per-session charts, metric selection and retention controls.
- Alert configuration with editable thresholds and per-device rules.
- Accessibility audit: keyboard navigation for every page, focus rings, accessible names and
  text equivalents for charts.
- Full IME-aware text input for search and path fields.
- Printable HTML report layout.

## Long term

- Windows and macOS collectors, only with real platform verification.
- Optional hardware-specific plugins for vendor sensors that expose documented interfaces.
- Installer packaging after redistribution obligations and project licensing are resolved.

## Explicit non-goals

Cloud sync, accounts, remote agents, web dashboards, REST/GraphQL APIs, databases other than
local SQLite, kernel drivers, hardware control (fan/clock/voltage/power), automated stress
testing, benchmark leaderboards, telemetry or crash uploads.
