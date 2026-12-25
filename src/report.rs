//! Local diagnostic report generation in plain text, JSON, CSV and
//! self-contained HTML.
//!
//! Reports are assembled from sanitized data: identifying values are omitted
//! or redacted by default, device-derived strings are escaped for HTML, and
//! CSV fields are guarded against formula injection.

use serde::Serialize;

use crate::metrics::flatten_snapshot;
use crate::model::devices::SmartData;
use crate::model::snapshot::{Inventory, Snapshot};
use crate::model::{Metric, Unit};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportFormat {
    Text,
    Json,
    Csv,
    Html,
}

impl ReportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Text => "txt",
            Self::Json => "json",
            Self::Csv => "csv",
            Self::Html => "html",
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::Text, Self::Json, Self::Csv, Self::Html]
    }
}

/// Sections the user may include.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReportScope {
    pub inventory: bool,
    pub telemetry: bool,
    pub sensors: bool,
    pub benchmarks: bool,
    pub history: bool,
}

impl Default for ReportScope {
    fn default() -> Self {
        Self {
            inventory: true,
            telemetry: true,
            sensors: true,
            benchmarks: false,
            history: false,
        }
    }
}

impl ReportScope {
    pub fn any(self) -> bool {
        self.inventory || self.telemetry || self.sensors || self.benchmarks || self.history
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReportBenchmark {
    pub workload: String,
    pub parameters: String,
    pub result: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistorySummary {
    pub sessions: u64,
    pub samples: u64,
    pub database_bytes: u64,
    pub oldest_start_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ReportOptions {
    pub format: ReportFormat,
    pub scope: ReportScope,
    /// Remove paths and identifier-shaped values. Defaults to true.
    pub redact: bool,
}

impl Default for ReportOptions {
    fn default() -> Self {
        Self {
            format: ReportFormat::Text,
            scope: ReportScope::default(),
            redact: true,
        }
    }
}

/// Borrowed inputs for a report.
pub struct ReportData<'a> {
    pub generated_at_ms: u64,
    pub app_version: &'a str,
    pub inventory: Option<&'a Inventory>,
    pub snapshot: Option<&'a Snapshot>,
    pub metrics: &'a [Metric],
    pub benchmarks: &'a [ReportBenchmark],
    pub smart: &'a [SmartData],
    pub history: Option<&'a HistorySummary>,
}

#[derive(Debug, Clone, Serialize)]
struct Document {
    title: String,
    app_version: String,
    generated_at_ms: u64,
    sections: Vec<Section>,
    metrics: Vec<MetricRow>,
}

#[derive(Debug, Clone, Serialize)]
struct Section {
    title: String,
    entries: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
struct MetricRow {
    section: String,
    metric: String,
    device: String,
    value: String,
    unit: String,
    availability: String,
    source: String,
}

/// Escape text for HTML element content and attribute values.
pub fn html_escape(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            _ => output.push(character),
        }
    }
    output
}

/// Guard a CSV field against spreadsheet formula injection without corrupting
/// legitimate numbers (including negative ones).
pub fn csv_safe(field: &str) -> String {
    if field.parse::<f64>().is_ok() {
        return field.to_string();
    }
    if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{field}")
    } else {
        field.to_string()
    }
}

/// Hide personal filesystem paths, also inside a sentence.
///
/// A text that is itself a path is hidden completely. Inside a sentence the
/// path ends at the first space, quote, bracket, comma or semicolon.
pub fn redact_path(text: &str) -> String {
    const REDACTED: &str = "<redacted-path>";
    const PERSONAL_PREFIXES: [&str; 6] = [
        "/home/",
        "/root/",
        "/run/media/",
        "/media/",
        "/tmp/",
        "/var/tmp/",
    ];
    let is_personal = |text: &str| {
        PERSONAL_PREFIXES
            .iter()
            .any(|prefix| text.starts_with(prefix))
    };
    if text == "/home" || is_personal(text) {
        return REDACTED.to_string();
    }
    let mut output = String::with_capacity(text.len());
    let mut previous = None;
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        // `/srv/home/x` and `file.d/tmp/x` are not personal paths.
        let continues_a_path = previous.is_some_and(|previous: char| {
            previous.is_alphanumeric() || matches!(previous, '/' | '.' | '_' | '-' | '~')
        });
        if character == '/' && !continues_a_path && is_personal(rest) {
            output.push_str(REDACTED);
            let end = rest
                .find(|c: char| c.is_whitespace() || "\"'`<>()[]{},;".contains(c))
                .unwrap_or(rest.len());
            rest = &rest[end..];
            previous = Some('>');
        } else {
            output.push(character);
            rest = &rest[character.len_utf8()..];
            previous = Some(character);
        }
    }
    output
}

/// Redact values that look like IP or MAC addresses. HardwareScope does not
/// collect them, but defense in depth protects free-form device text.
pub fn redact_identifiers(text: &str) -> String {
    let is_address_part = |c: char| c.is_ascii_hexdigit() || c == '.' || c == ':';
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest.find(is_address_part).unwrap_or(rest.len());
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest
            .find(|c: char| !is_address_part(c))
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        // `std::fs` contains the valid IPv6 address `d::f`.
        let in_word = output.ends_with(char::is_alphanumeric)
            || tail.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        if contains_address(run) || (!in_word && is_ipv6(run)) {
            output.push_str("<redacted>");
        } else {
            output.push_str(run);
        }
        rest = tail;
    }
    output
}

/// Whether `run`, made only of hexadecimal digits, dots and colons, holds a
/// MAC or IPv4 address.
fn contains_address(run: &str) -> bool {
    let parts: Vec<&str> = run.split(':').collect();
    let mac = parts
        .windows(6)
        .any(|window| window.iter().all(|part| part.len() == 2));
    let ipv4 = parts.iter().any(|part| {
        let part = part.trim_matches('.');
        // A preceding word such as `address` may end in hexadecimal letters.
        let digits = part.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        digits.split('.').count() == 4
            && digits.split('.').all(|octet| {
                (1..=3).contains(&octet.len()) && octet.chars().all(|c| c.is_ascii_digit())
            })
    });
    mac || ipv4
}

fn is_ipv6(run: &str) -> bool {
    run.trim_end_matches('.')
        .parse::<std::net::Ipv6Addr>()
        .is_ok_and(|address| !address.is_unspecified())
}

fn sanitize(text: &str, redact: bool) -> String {
    let text = text.replace(['\n', '\r', '\t'], " ");
    let text = text.trim();
    if redact {
        redact_identifiers(&redact_path(text))
    } else {
        text.to_string()
    }
}

fn or_unavailable(value: Option<&str>) -> String {
    value.unwrap_or("unavailable").to_string()
}

fn build_document(data: &ReportData, options: &ReportOptions) -> Document {
    let redact = options.redact;
    let mut sections = Vec::new();

    if options.scope.inventory
        && let Some(inventory) = data.inventory
    {
        let cpu = &inventory.cpu;
        let mut entries = vec![
            (
                "CPU model".to_string(),
                or_unavailable(cpu.model_name.as_deref()),
            ),
            (
                "CPU vendor".to_string(),
                or_unavailable(cpu.vendor.as_deref()),
            ),
            ("Architecture".to_string(), cpu.architecture.clone()),
            (
                "Physical packages".to_string(),
                cpu.physical_packages.to_string(),
            ),
            ("Physical cores".to_string(), cpu.physical_cores.to_string()),
            (
                "Logical processors".to_string(),
                cpu.logical_processors.to_string(),
            ),
            (
                "Total memory".to_string(),
                Unit::Bytes.format(inventory.total_memory_bytes as f64),
            ),
            (
                "System vendor".to_string(),
                or_unavailable(inventory.dmi.system_vendor.as_deref()),
            ),
            (
                "System model".to_string(),
                or_unavailable(inventory.dmi.system_model.as_deref()),
            ),
            (
                "Board".to_string(),
                or_unavailable(inventory.dmi.board_name.as_deref()),
            ),
            (
                "BIOS vendor".to_string(),
                or_unavailable(inventory.dmi.bios_vendor.as_deref()),
            ),
            (
                "BIOS version".to_string(),
                or_unavailable(inventory.dmi.bios_version.as_deref()),
            ),
            (
                "Boot mode".to_string(),
                or_unavailable(inventory.dmi.boot_mode.as_deref()),
            ),
            (
                "Operating system".to_string(),
                or_unavailable(inventory.os.name.as_deref()),
            ),
            (
                "OS version".to_string(),
                or_unavailable(inventory.os.version.as_deref()),
            ),
            (
                "Kernel".to_string(),
                or_unavailable(inventory.os.kernel.as_deref()),
            ),
            (
                "Desktop".to_string(),
                or_unavailable(inventory.os.desktop.as_deref()),
            ),
            (
                "Session type".to_string(),
                or_unavailable(inventory.os.session_type.as_deref()),
            ),
            (
                "Virtualization".to_string(),
                or_unavailable(inventory.os.virtualization.as_deref()),
            ),
            (
                "Container".to_string(),
                or_unavailable(inventory.os.container.as_deref()),
            ),
        ];
        entries.push((
            "Graphics adapters".to_string(),
            if inventory.gpus.is_empty() {
                "none".to_string()
            } else {
                inventory
                    .gpus
                    .iter()
                    .map(|gpu| {
                        format!(
                            "{} [{}]",
                            gpu.name,
                            gpu.driver.as_deref().unwrap_or("driver unavailable")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            },
        ));
        entries.push((
            "Storage devices".to_string(),
            inventory
                .disks
                .iter()
                .filter(|disk| disk.kind == crate::model::snapshot::DiskKind::Physical)
                .map(|disk| {
                    format!(
                        "{} {}",
                        disk.name,
                        disk.size_bytes
                            .map(|size| Unit::Bytes.format(size as f64))
                            .unwrap_or_else(|| "capacity unavailable".to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join("; "),
        ));
        entries.push((
            "Network interfaces".to_string(),
            inventory
                .network
                .iter()
                .map(|interface| format!("{} ({})", interface.name, interface.kind))
                .collect::<Vec<_>>()
                .join("; "),
        ));
        let mut pci_classes: std::collections::BTreeMap<&str, usize> = Default::default();
        for device in &inventory.pci_devices {
            *pci_classes.entry(device.class_name.as_str()).or_insert(0) += 1;
        }
        entries.push((
            "PCI devices".to_string(),
            format!(
                "{} devices: {}",
                inventory.pci_devices.len(),
                pci_classes
                    .iter()
                    .map(|(class, count)| format!("{class} x{count}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
        entries.push((
            "USB devices".to_string(),
            format!(
                "{} devices: {}",
                inventory.usb_devices.len(),
                inventory
                    .usb_devices
                    .iter()
                    .map(|device| format!("{} [{}]", device.topology, device.class_name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
        sections.push(Section {
            title: "Hardware inventory".to_string(),
            entries: entries
                .into_iter()
                .map(|(key, value)| (key, sanitize(&value, redact)))
                .collect(),
        });
    }

    if options.scope.inventory && !data.smart.is_empty() {
        let entries = data
            .smart
            .iter()
            .map(|smart| {
                let detail = format!(
                    "{} · health {} · {} · {} · spare {} · used {} · media errors {} · host written {}",
                    smart.availability.as_str(),
                    smart
                        .health_passed
                        .map(|passed| if passed { "passed" } else { "failed" })
                        .unwrap_or("unavailable"),
                    smart
                        .temperature_c
                        .map(|value| Unit::Celsius.format(value))
                        .unwrap_or_else(|| "temperature unavailable".to_string()),
                    smart
                        .power_on_hours
                        .map(|hours| format!("{hours} power-on hours"))
                        .unwrap_or_else(|| "power-on hours unavailable".to_string()),
                    smart
                        .available_spare_percent
                        .map(|value| format!("{value:.0} %"))
                        .unwrap_or_else(|| "n/a".to_string()),
                    smart
                        .percentage_used
                        .map(|value| format!("{value:.0} %"))
                        .unwrap_or_else(|| "n/a".to_string()),
                    smart
                        .media_errors
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "n/a".to_string()),
                    smart
                        .host_written_bytes
                        .map(|value| Unit::Bytes.format(value as f64))
                        .unwrap_or_else(|| "n/a".to_string()),
                );
                (sanitize(&smart.device, redact), sanitize(&detail, redact))
            })
            .collect();
        sections.push(Section {
            title: "Storage health".to_string(),
            entries,
        });
    }

    if options.scope.telemetry
        && let Some(snapshot) = data.snapshot
    {
        let cpu = &snapshot.cpu;
        let memory = &snapshot.memory;
        let mut entries = vec![
            (
                "CPU total utilization".to_string(),
                percent(cpu.total_usage_percent),
            ),
            ("CPU user".to_string(), percent(cpu.user_percent)),
            ("CPU system".to_string(), percent(cpu.system_percent)),
            ("CPU I/O wait".to_string(), percent(cpu.iowait_percent)),
            (
                "CPU average reported frequency".to_string(),
                cpu.average_frequency_hz
                    .map(|value| Unit::Hertz.format(value))
                    .unwrap_or_else(|| "unavailable".to_string()),
            ),
            (
                "Load average (1/5/15)".to_string(),
                format!(
                    "{:.2} / {:.2} / {:.2}",
                    cpu.load_average.one, cpu.load_average.five, cpu.load_average.fifteen
                ),
            ),
            (
                "Memory total".to_string(),
                Unit::Bytes.format(memory.total_bytes as f64),
            ),
            (
                "Memory available".to_string(),
                memory
                    .available_bytes
                    .map(|v| Unit::Bytes.format(v as f64))
                    .unwrap_or_else(|| "unavailable".to_string()),
            ),
            (
                "Swap used".to_string(),
                memory
                    .swap_used_bytes
                    .map(|v| Unit::Bytes.format(v as f64))
                    .unwrap_or_else(|| "unavailable".to_string()),
            ),
            (
                "Disk read".to_string(),
                sum_bytes(snapshot.disks.iter().map(|d| d.read_bytes_per_sec)),
            ),
            (
                "Disk write".to_string(),
                sum_bytes(snapshot.disks.iter().map(|d| d.write_bytes_per_sec)),
            ),
        ];
        for gpu in &snapshot.gpus {
            entries.push((
                format!("GPU {}", gpu.id),
                format!(
                    "utilization {} · temperature {} · power {}",
                    percent(gpu.utilization_percent),
                    gpu.temperature_c
                        .map(|v| Unit::Celsius.format(v))
                        .unwrap_or_else(|| "unavailable".to_string()),
                    gpu.power_watts
                        .map(|v| Unit::Watts.format(v))
                        .unwrap_or_else(|| "unavailable".to_string()),
                ),
            ));
        }
        for battery in &snapshot.batteries {
            entries.push((
                format!("Battery {}", battery.name),
                format!(
                    "{} · {} · {}",
                    battery.status,
                    percent(battery.capacity_percent),
                    battery
                        .health_percent_estimate
                        .map(|v| format!("health estimate {v:.1} %"))
                        .unwrap_or_else(|| "health unavailable".to_string())
                ),
            ));
        }
        sections.push(Section {
            title: "Telemetry snapshot".to_string(),
            entries: entries
                .into_iter()
                .map(|(key, value)| (key, sanitize(&value, redact)))
                .collect(),
        });
    }

    if options.scope.benchmarks && !data.benchmarks.is_empty() {
        sections.push(Section {
            title: "Benchmark results".to_string(),
            entries: data
                .benchmarks
                .iter()
                .map(|benchmark| {
                    (
                        sanitize(&benchmark.workload, redact),
                        sanitize(
                            &format!(
                                "{} · parameters: {} · {}",
                                benchmark.result, benchmark.parameters, benchmark.created_at_ms
                            ),
                            redact,
                        ),
                    )
                })
                .collect(),
        });
    }

    if options.scope.history
        && let Some(history) = data.history
    {
        sections.push(Section {
            title: "History summary".to_string(),
            entries: vec![
                ("Sessions".to_string(), history.sessions.to_string()),
                ("Samples".to_string(), history.samples.to_string()),
                (
                    "Database size".to_string(),
                    Unit::Bytes.format(history.database_bytes as f64),
                ),
                (
                    "Oldest session".to_string(),
                    history
                        .oldest_start_ms
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "none".to_string()),
                ),
            ],
        });
    }

    let mut metrics = Vec::new();
    if options.scope.sensors {
        let rows: Vec<Metric> = if data.metrics.is_empty() {
            data.snapshot
                .map(|snapshot| flatten_snapshot(snapshot, data.generated_at_ms))
                .unwrap_or_default()
        } else {
            data.metrics.to_vec()
        };
        for metric in &rows {
            metrics.push(MetricRow {
                section: "Sensors and metrics".to_string(),
                metric: sanitize(&metric.label, redact),
                device: sanitize(metric.device.as_deref().unwrap_or(""), redact),
                value: metric
                    .value
                    .map(|value| format!("{value:.6}"))
                    .unwrap_or_default(),
                unit: metric.unit.symbol().to_string(),
                availability: metric.availability.as_str().to_string(),
                source: if redact {
                    String::new()
                } else {
                    metric.source.clone()
                },
            });
        }
    }

    Document {
        title: "HardwareScope diagnostic report".to_string(),
        app_version: data.app_version.to_string(),
        generated_at_ms: data.generated_at_ms,
        sections,
        metrics,
    }
}

fn percent(value: Option<f64>) -> String {
    value
        .map(|v| format!("{v:.1} %"))
        .unwrap_or_else(|| "unavailable".to_string())
}

fn sum_bytes(values: impl Iterator<Item = Option<f64>>) -> String {
    let (sum, count) = values.fold((0.0, 0), |(sum, count), value| match value {
        Some(value) => (sum + value, count + 1),
        None => (sum, count),
    });
    if count == 0 {
        "unavailable".to_string()
    } else {
        format!("{}/s", Unit::Bytes.format(sum))
    }
}

fn render_text(document: &Document) -> String {
    let mut output = String::new();
    output.push_str(&format!("{}\n", document.title));
    output.push_str(&format!(
        "Application version: {}\nGenerated at (Unix ms): {}\n\n",
        document.app_version, document.generated_at_ms
    ));
    for section in &document.sections {
        output.push_str(&format!("== {} ==\n", section.title));
        for (key, value) in &section.entries {
            output.push_str(&format!("{key}: {value}\n"));
        }
        output.push('\n');
    }
    if !document.metrics.is_empty() {
        output.push_str("== Sensors and metrics ==\n");
        for row in &document.metrics {
            let device = if row.device.is_empty() {
                String::new()
            } else {
                format!(" [{}]", row.device)
            };
            let value = if row.availability == "available" {
                format!("{} {}", row.value, row.unit)
            } else {
                row.availability.clone()
            };
            output.push_str(&format!("{}{}: {}\n", row.metric, device, value));
        }
    }
    output
}

fn render_json(document: &Document) -> String {
    serde_json::to_string_pretty(document).unwrap_or_else(|_| "{}".to_string())
}

fn render_csv(document: &Document) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    let _ = writer.write_record([
        "section",
        "metric",
        "device",
        "value",
        "unit",
        "availability",
        "source",
    ]);
    for row in &document.metrics {
        let _ = writer.write_record([
            csv_safe(&row.section),
            csv_safe(&row.metric),
            csv_safe(&row.device),
            csv_safe(&row.value),
            csv_safe(&row.unit),
            csv_safe(&row.availability),
            csv_safe(&row.source),
        ]);
    }
    for section in &document.sections {
        for (key, value) in &section.entries {
            let _ = writer.write_record([
                csv_safe(&section.title),
                csv_safe(key),
                String::new(),
                csv_safe(value),
                String::new(),
                "available".to_string(),
                String::new(),
            ]);
        }
    }
    let bytes = writer.into_inner().unwrap_or_default();
    String::from_utf8(bytes).unwrap_or_default()
}

fn render_html(document: &Document) -> String {
    let mut output = String::new();
    output.push_str(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>HardwareScope diagnostic report</title>\
         <style>\
         :root{color-scheme:dark light}\
         body{font-family:system-ui,-apple-system,'Segoe UI',sans-serif;margin:0;padding:2.5rem;background:#0f1216;color:#e6e8ec;line-height:1.5}\
         main{max-width:60rem;margin:0 auto}\
         h1{font-size:1.5rem;margin:0 0 .25rem}h2{font-size:1rem;margin:2rem 0 .5rem;color:#9da7b3;text-transform:uppercase;letter-spacing:.08em}\
         .meta{color:#7d8794;font-size:.85rem;margin-bottom:2rem}\
         table{border-collapse:collapse;width:100%;font-size:.875rem}\
         th,td{text-align:left;padding:.4rem .6rem;border-bottom:1px solid #232a33;vertical-align:top}\
         th{color:#9da7b3;font-weight:600}\
         td.num{font-variant-numeric:tabular-nums}\
         .unavailable{color:#d7a24c}\
         code{font-family:ui-monospace,'JetBrains Mono',monospace;font-size:.8em;color:#9da7b3}\
         </style></head><body><main>\n",
    );
    output.push_str(&format!("<h1>{}</h1>\n", html_escape(&document.title)));
    output.push_str(&format!(
        "<p class=\"meta\">Application version {} &middot; generated at Unix ms {}</p>\n",
        html_escape(&document.app_version),
        document.generated_at_ms
    ));
    for section in &document.sections {
        output.push_str(&format!(
            "<h2>{}</h2>\n<table>\n",
            html_escape(&section.title)
        ));
        for (key, value) in &section.entries {
            output.push_str(&format!(
                "<tr><th>{}</th><td>{}</td></tr>\n",
                html_escape(key),
                html_escape(value)
            ));
        }
        output.push_str("</table>\n");
    }
    if !document.metrics.is_empty() {
        output.push_str("<h2>Sensors and metrics</h2>\n<table>\n<tr><th>Metric</th><th>Device</th><th>Value</th><th>Availability</th></tr>\n");
        for row in &document.metrics {
            let value = if row.availability == "available" {
                format!("{} {}", row.value, row.unit)
            } else {
                String::new()
            };
            let class = if row.availability == "available" {
                "num"
            } else {
                "num unavailable"
            };
            output.push_str(&format!(
                "<tr><td>{}</td><td><code>{}</code></td><td class=\"{}\">{}</td><td>{}</td></tr>\n",
                html_escape(&row.metric),
                html_escape(&row.device),
                class,
                html_escape(value.trim()),
                html_escape(&row.availability)
            ));
        }
        output.push_str("</table>\n");
    }
    output.push_str("</main></body></html>\n");
    output
}

/// Render a complete report in the requested format.
pub fn render_report(data: &ReportData, options: &ReportOptions) -> String {
    let document = build_document(data, options);
    match options.format {
        ReportFormat::Text => render_text(&document),
        ReportFormat::Json => render_json(&document),
        ReportFormat::Csv => render_csv(&document),
        ReportFormat::Html => render_html(&document),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MetricKind;
    use crate::model::snapshot::{
        CpuInfo, CpuSample, DmiInfo, MemorySample, OsInfo, SensorCategory, SensorReading,
    };

    fn inventory() -> Inventory {
        Inventory {
            cpu: CpuInfo {
                model_name: Some("Example CPU <script>alert(1)</script>".to_string()),
                vendor: Some("ExampleVendor".to_string()),
                physical_cores: 4,
                logical_processors: 8,
                ..Default::default()
            },
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            dmi: DmiInfo {
                system_vendor: Some("Vendor".to_string()),
                system_model: Some("Model".to_string()),
                board_name: Some("Board".to_string()),
                bios_vendor: Some("Firmware Vendor".to_string()),
                ..Default::default()
            },
            os: OsInfo {
                name: Some("Ubuntu".to_string()),
                kernel: Some("7.0.0".to_string()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            cpu: CpuSample {
                total_usage_percent: Some(12.5),
                ..Default::default()
            },
            memory: MemorySample {
                total_bytes: 1024,
                available_bytes: None,
                ..Default::default()
            },
            sensors: vec![SensorReading {
                id: "chip:temp:evil".to_string(),
                chip: "chip".to_string(),
                device: Some("chip".to_string()),
                label: "<img src=x onerror=alert(1)>".to_string(),
                category: SensorCategory::Temperature,
                unit: Unit::Celsius,
                availability: crate::model::Availability::Available,
                value: Some(42.0),
                source: "/sys/class/hwmon/hwmon0/temp1_input".to_string(),
                timestamp_ms: 0,
            }],
            ..Default::default()
        }
    }

    fn metric() -> Metric {
        Metric::new(
            "test.metric",
            "=HYPERLINK(\"http://evil\")",
            Unit::Percent,
            MetricKind::Instantaneous,
            "/proc/test",
            None,
            1,
        )
    }

    fn options(format: ReportFormat) -> ReportOptions {
        ReportOptions {
            format,
            scope: ReportScope::default(),
            redact: true,
        }
    }

    #[test]
    fn html_escaping_blocks_markup() {
        assert_eq!(html_escape("<b>&\"'"), "&lt;b&gt;&amp;&quot;&#39;");
        let inv = inventory();
        let snap = snapshot();
        let metrics = [metric()];
        let data = ReportData {
            generated_at_ms: 1,
            app_version: "0.1.0",
            inventory: Some(&inv),
            snapshot: Some(&snap),
            metrics: &metrics,
            benchmarks: &[],
            smart: &[],
            history: None,
        };
        let html = render_report(&data, &options(ReportFormat::Html));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(!html.contains("<img src=x"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn csv_formula_injection_is_neutralized() {
        assert_eq!(csv_safe("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(csv_safe("+1+1"), "'+1+1");
        assert_eq!(csv_safe("@cmd"), "'@cmd");
        // Legitimate numbers, including negative ones, are untouched.
        assert_eq!(csv_safe("-42.5"), "-42.5");
        assert_eq!(csv_safe("42"), "42");
        assert_eq!(csv_safe("normal text"), "normal text");
    }

    #[test]
    fn csv_output_parses_and_guards_metrics() {
        let inv = inventory();
        let snap = snapshot();
        let metrics = [metric()];
        let data = ReportData {
            generated_at_ms: 1,
            app_version: "0.1.0",
            inventory: Some(&inv),
            snapshot: Some(&snap),
            metrics: &metrics,
            benchmarks: &[],
            smart: &[],
            history: None,
        };
        let csv = render_report(&data, &options(ReportFormat::Csv));
        let mut reader = csv::Reader::from_reader(csv.as_bytes());
        assert_eq!(reader.headers().unwrap().get(0), Some("section"));
        let records: Vec<csv::StringRecord> = reader.records().map(|r| r.unwrap()).collect();
        assert!(!records.is_empty());
        assert!(
            records
                .iter()
                .any(|record| record.get(1).is_some_and(|v| v.starts_with("'=HYPERLINK")))
        );
    }

    #[test]
    fn personal_paths_are_redacted() {
        assert_eq!(redact_path("/home/alex/secret"), "<redacted-path>");
        assert_eq!(redact_path("/media/usb/private"), "<redacted-path>");
        assert_eq!(redact_path("/sys/class/hwmon"), "/sys/class/hwmon");
    }

    #[test]
    fn personal_paths_inside_text_are_redacted() {
        assert_eq!(
            redact_path("cannot open '/home/alex/a.db': denied, see /media/alex/log (full)"),
            "cannot open '<redacted-path>': denied, see <redacted-path> (full)"
        );
        assert_eq!(
            redact_path("path=/root/key; ok"),
            "path=<redacted-path>; ok"
        );
        for unchanged in ["/srv/home/data", "see /usr/lib/tmp/x", "și /var/log", ""] {
            assert_eq!(redact_path(unchanged), unchanged);
        }
    }

    #[test]
    fn addresses_are_redacted_in_every_position() {
        for (text, expected) in [
            ("http://192.168.1.10:8080/x", "http://<redacted>/x"),
            ("ip=10.0.0.7/24.", "ip=<redacted>/24."),
            ("mac=AA:bb:cc:dd:ee:0f", "mac=<redacted>"),
            ("from fe80::1ff:fe23:4567:890a%eth0", "from <redacted>%eth0"),
            ("[2001:db8::1]:443", "[<redacted>]:443"),
        ] {
            assert_eq!(redact_identifiers(text), expected);
        }
        for unchanged in [
            "gpu.pci:0000:01:00.0.power",
            "kernel 7.0.0-48  at 12:34:56",
            "deadbeef 1:2",
            "std::fs::read",
        ] {
            assert_eq!(redact_identifiers(unchanged), unchanged);
        }
    }

    #[test]
    fn identifier_shaped_tokens_are_redacted() {
        let text = redact_identifiers("device 192.168.1.10 mac aa:bb:cc:dd:ee:ff ok");
        assert!(!text.contains("192.168.1.10"));
        assert!(!text.contains("aa:bb:cc:dd:ee:ff"));
        assert!(text.contains("device"));
        assert!(text.contains("ok"));
    }

    #[test]
    fn json_report_is_valid_and_redacted() {
        let inv = inventory();
        let snap = snapshot();
        let metrics = [metric()];
        let data = ReportData {
            generated_at_ms: 1,
            app_version: "0.1.0",
            inventory: Some(&inv),
            snapshot: Some(&snap),
            metrics: &metrics,
            benchmarks: &[],
            smart: &[],
            history: None,
        };
        let json = render_report(&data, &options(ReportFormat::Json));
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["title"], "HardwareScope diagnostic report");
        assert!(!json.contains("permission"));
        assert!(json.contains("available"));
    }

    #[test]
    fn unavailable_metrics_are_reported_as_states_not_zero() {
        let metrics = [metric()];
        let data = ReportData {
            generated_at_ms: 1,
            app_version: "0.1.0",
            inventory: None,
            snapshot: None,
            metrics: &metrics,
            benchmarks: &[],
            smart: &[],
            history: None,
        };
        let text = render_report(&data, &options(ReportFormat::Text));
        assert!(text.contains("unsupported"));
        assert!(!text.contains("0.000000"));
    }

    #[test]
    fn scope_without_sections_produces_empty_body() {
        let data = ReportData {
            generated_at_ms: 1,
            app_version: "0.1.0",
            inventory: None,
            snapshot: None,
            metrics: &[],
            benchmarks: &[],
            smart: &[],
            history: None,
        };
        let options = ReportOptions {
            format: ReportFormat::Text,
            scope: ReportScope {
                inventory: false,
                telemetry: false,
                sensors: false,
                benchmarks: false,
                history: false,
            },
            redact: true,
        };
        let text = render_report(&data, &options);
        assert!(text.contains("HardwareScope diagnostic report"));
    }
}
