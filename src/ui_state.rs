//! Pure interface state: navigation, filtering, sorting and selections.
//!
//! Keeping this independent of GPUI makes the interaction logic testable
//! without a display server. Rendering lives in the binary.

use std::collections::{HashMap, HashSet};

use crate::alerts::AlertMetric;
use crate::config::Settings;
use crate::model::snapshot::{GpuSample, ProcessSample, SensorCategory, SensorReading};

/// Editable single-line text state with char-boundary safe cursor and
/// selection. Clipboard transfer is performed by the caller, never globally.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInput {
    pub text: String,
    /// Byte offset at a UTF-8 character boundary.
    pub cursor: usize,
    /// Selection anchor; `None` means no selection.
    pub anchor: Option<usize>,
    /// Byte range of uncommitted IME composition text, if any.
    pub marked: Option<(usize, usize)>,
}

impl TextInput {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self {
            text,
            cursor,
            anchor: None,
            marked: None,
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.len();
        self.anchor = None;
        self.marked = None;
    }

    fn previous_boundary(&self, at: usize) -> usize {
        self.text[..at]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    fn next_boundary(&self, at: usize) -> usize {
        self.text[at..]
            .char_indices()
            .nth(1)
            .map(|(index, _)| at + index)
            .unwrap_or(self.text.len())
    }

    fn clamp(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while at > 0 && !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some((anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|(start, end)| &self.text[start..end])
    }

    pub fn has_selection(&self) -> bool {
        self.selection().is_some()
    }

    fn move_to(&mut self, target: usize, extend: bool) {
        let target = self.clamp(target);
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = target;
    }

    pub fn move_left(&mut self, extend: bool) {
        let target = match self.selection() {
            Some((start, _)) if !extend => start,
            _ => self.previous_boundary(self.cursor),
        };
        self.move_to(target, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        let target = match self.selection() {
            Some((_, end)) if !extend => end,
            _ => self.next_boundary(self.cursor),
        };
        self.move_to(target, extend);
    }

    pub fn home(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn end(&mut self, extend: bool) {
        let end = self.text.len();
        self.move_to(end, extend);
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    fn remove_selection(&mut self) -> Option<String> {
        let (start, end) = self.selection()?;
        let removed = self.text[start..end].to_string();
        self.text.replace_range(start..end, "");
        self.cursor = start;
        self.anchor = None;
        Some(removed)
    }

    /// Insert text at the cursor, replacing any selection.
    pub fn insert(&mut self, value: &str) {
        self.remove_selection();
        let cursor = self.clamp(self.cursor);
        self.text.insert_str(cursor, value);
        self.cursor = cursor + value.len();
        self.anchor = None;
        self.marked = None;
    }

    pub fn backspace(&mut self) {
        if self.remove_selection().is_some() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let previous = self.previous_boundary(self.cursor);
        self.text.replace_range(previous..self.cursor, "");
        self.cursor = previous;
        self.marked = None;
    }

    pub fn delete(&mut self) {
        if self.remove_selection().is_some() {
            return;
        }
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        self.marked = None;
    }

    /// Cut the selection and return it for clipboard publication.
    pub fn cut(&mut self) -> Option<String> {
        self.remove_selection()
    }

    /// Copy the selection (the caller publishes it).
    pub fn copy(&self) -> Option<String> {
        self.selected_text().map(str::to_string)
    }

    pub fn paste(&mut self, value: &str) {
        self.insert(value);
    }

    /// Replace a byte range with committed text (used by IME commits).
    ///
    /// Bounds are clamped to character boundaries and reversed ranges are
    /// normalized. Returns the removed text.
    pub fn replace_range(&mut self, start: usize, end: usize, value: &str) -> String {
        let mut start = self.clamp(start);
        let mut end = self.clamp(end);
        if end < start {
            std::mem::swap(&mut start, &mut end);
        }
        let removed = self.text[start..end].to_string();
        self.text.replace_range(start..end, value);
        self.cursor = start + value.len();
        self.anchor = None;
        self.marked = None;
        removed
    }

    /// Selection as UTF-16 offsets plus the head direction, as required by
    /// GPUI's input handler. Collapsed selections have an empty range.
    pub fn utf16_selection(&self) -> (std::ops::Range<usize>, bool) {
        match self.selection() {
            Some((start, end)) => (
                crate::text::utf16_index_from_byte(&self.text, start)
                    ..crate::text::utf16_index_from_byte(&self.text, end),
                self.anchor.is_some_and(|anchor| anchor > self.cursor),
            ),
            None => {
                let cursor = crate::text::utf16_index_from_byte(&self.text, self.cursor);
                (cursor..cursor, false)
            }
        }
    }
}

/// Editable recording metadata fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionField {
    Name,
    Description,
}

/// Inline recording metadata editor.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionEdit {
    pub id: i64,
    pub field: SessionField,
    pub input: TextInput,
}

/// Smallest span a chart can zoom to.
pub const MIN_CHART_SPAN_MS: u64 = 5_000;

/// Pointer inspection result for a chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartHover {
    pub fraction: f32,
    pub timestamp_ms: u64,
}

/// Per-chart interaction state (not persisted).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChartViewState {
    pub hover: Option<ChartHover>,
    pub zoom: Option<(u64, u64)>,
    pub frozen: bool,
}

fn clamp_range(range: (u64, u64), full: (u64, u64)) -> (u64, u64) {
    let (full_start, full_end) = (full.0.min(full.1), full.0.max(full.1));
    let mut start = range.0.clamp(full_start, full_end);
    let mut end = range.1.clamp(full_start, full_end);
    if end < start {
        std::mem::swap(&mut start, &mut end);
    }
    let minimum = MIN_CHART_SPAN_MS.min(full_end - full_start);
    if end.saturating_sub(start) < minimum {
        let middle = (start + end) / 2;
        start = middle.saturating_sub(minimum / 2).max(full_start);
        end = (start + minimum).min(full_end);
    }
    (start, end)
}

/// Zoom around the center of the current range. `factor < 1` zooms in.
pub fn zoom_range(current: (u64, u64), full: (u64, u64), factor: f64) -> (u64, u64) {
    if full.1 <= full.0 {
        return full;
    }
    let (start, end) = clamp_range(current, full);
    let span = (end - start) as f64;
    let center = (start as f64 + end as f64) / 2.0;
    let minimum = MIN_CHART_SPAN_MS.min(full.1 - full.0);
    let new_span =
        (span * factor.clamp(0.05, 20.0)).clamp(minimum as f64, (full.1 - full.0) as f64);
    let mut new_start = (center - new_span / 2.0).round() as u64;
    new_start = new_start.clamp(full.0, full.1 - new_span as u64);
    (new_start, new_start + new_span as u64)
}

/// Pan by a quarter of the visible span. Negative direction moves to the past.
pub fn pan_range(current: (u64, u64), full: (u64, u64), direction: i8) -> (u64, u64) {
    if full.1 <= full.0 {
        return full;
    }
    let (start, end) = clamp_range(current, full);
    let span = end - start;
    let shift = (span as f64 * 0.25 * direction as f64).round() as i64;
    let mut new_start = (start as i64 + shift).clamp(full.0 as i64, (full.1 - span) as i64) as u64;
    let mut new_end = new_start + span;
    if new_end > full.1 {
        new_end = full.1;
        new_start = new_end - span;
    }
    (new_start, new_end)
}

/// Top-level workspace sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Overview,
    Processor,
    Graphics,
    Memory,
    Motherboard,
    Topology,
    Storage,
    Sensors,
    Power,
    Network,
    Processes,
    System,
    Diagnostics,
    Fleet,
    Firmware,
    Profiles,
    Trends,
    Comparison,
    Investigation,
    Benchmarks,
    History,
    Reports,
    Settings,
}

impl Page {
    pub const ALL: [Page; 23] = [
        Page::Overview,
        Page::Processor,
        Page::Graphics,
        Page::Memory,
        Page::Motherboard,
        Page::Topology,
        Page::Storage,
        Page::Sensors,
        Page::Power,
        Page::Network,
        Page::Processes,
        Page::System,
        Page::Diagnostics,
        Page::Fleet,
        Page::Firmware,
        Page::Profiles,
        Page::Trends,
        Page::Comparison,
        Page::Investigation,
        Page::Benchmarks,
        Page::History,
        Page::Reports,
        Page::Settings,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Overview => "nav.overview",
            Self::Processor => "nav.processor",
            Self::Graphics => "nav.graphics",
            Self::Memory => "nav.memory",
            Self::Motherboard => "nav.motherboard",
            Self::Topology => "nav.topology",
            Self::Storage => "nav.storage",
            Self::Sensors => "nav.sensors",
            Self::Power => "nav.power",
            Self::Network => "nav.network",
            Self::Processes => "nav.processes",
            Self::System => "nav.system",
            Self::Diagnostics => "nav.diagnostics",
            Self::Fleet => "nav.fleet",
            Self::Firmware => "nav.firmware",
            Self::Profiles => "nav.profiles",
            Self::Trends => "nav.trends",
            Self::Comparison => "nav.comparison",
            Self::Investigation => "nav.investigation",
            Self::Benchmarks => "nav.benchmarks",
            Self::History => "nav.history",
            Self::Reports => "nav.reports",
            Self::Settings => "nav.settings",
        }
    }

    /// Compact monospace marker used instead of emoji or mixed icon styles.
    /// Embedded SVG asset path for this section.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Overview => "icons/overview.svg",
            Self::Processor => "icons/processor.svg",
            Self::Graphics => "icons/graphics.svg",
            Self::Memory => "icons/memory.svg",
            Self::Motherboard => "icons/motherboard.svg",
            Self::Topology => "icons/topology.svg",
            Self::Storage => "icons/storage.svg",
            Self::Sensors => "icons/sensors.svg",
            Self::Power => "icons/power.svg",
            Self::Network => "icons/network.svg",
            Self::Processes => "icons/processes.svg",
            Self::System => "icons/system.svg",
            Self::Diagnostics => "icons/diagnostics.svg",
            Self::Fleet => "icons/fleet.svg",
            Self::Firmware => "icons/firmware.svg",
            Self::Profiles => "icons/profiles.svg",
            Self::Trends => "icons/trends.svg",
            Self::Comparison => "icons/comparison.svg",
            Self::Investigation => "icons/investigation.svg",
            Self::Benchmarks => "icons/benchmarks.svg",
            Self::History => "icons/history.svg",
            Self::Reports => "icons/reports.svg",
            Self::Settings => "icons/settings.svg",
        }
    }

    pub fn marker(self) -> &'static str {
        match self {
            Self::Overview => "OV",
            Self::Processor => "CPU",
            Self::Graphics => "GPU",
            Self::Memory => "RAM",
            Self::Motherboard => "MB",
            Self::Topology => "TOP",
            Self::Storage => "SSD",
            Self::Sensors => "SNS",
            Self::Power => "PWR",
            Self::Network => "NET",
            Self::Processes => "PS",
            Self::System => "OS",
            Self::Diagnostics => "DIA",
            Self::Fleet => "FLT",
            Self::Firmware => "FWM",
            Self::Profiles => "PRF",
            Self::Trends => "TRD",
            Self::Comparison => "CMP",
            Self::Investigation => "INV",
            Self::Benchmarks => "BEN",
            Self::History => "HIS",
            Self::Reports => "RPT",
            Self::Settings => "SET",
        }
    }

    pub fn next(self) -> Self {
        let index = Self::ALL.iter().position(|page| *page == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    pub fn previous(self) -> Self {
        let index = Self::ALL.iter().position(|page| *page == self).unwrap_or(0);
        Self::ALL[(index + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Map a sensor to an existing aggregate alert metric, only when the mapping
/// is semantically sound. Arbitrary sensors return `None`.
pub fn alert_metric_for_sensor(sensor: &SensorReading) -> Option<AlertMetric> {
    if sensor.category != SensorCategory::Temperature {
        return None;
    }
    let chip = sensor.chip.to_ascii_lowercase();
    let label = sensor.label.to_ascii_lowercase();
    if chip.contains("coretemp")
        || chip.contains("k10temp")
        || chip.contains("zenpower")
        || chip.contains("cpu_thermal")
        || label.contains("package")
        || label.contains("tctl")
    {
        Some(AlertMetric::CpuTemperature)
    } else if chip.contains("amdgpu")
        || chip.contains("nvidia")
        || chip.contains("radeon")
        || chip.contains("i915")
        || chip.contains("xe")
    {
        Some(AlertMetric::GpuTemperature)
    } else if chip.contains("nvme") || chip.contains("drivetemp") {
        Some(AlertMetric::StorageTemperature)
    } else {
        None
    }
}

/// One row of a process tree in display order.
#[derive(Debug, Clone)]
pub struct ProcessNode<'a> {
    pub depth: usize,
    pub process: &'a ProcessSample,
}

/// Order processes as a parent/child tree with deterministic sibling order.
///
/// PID reuse is not an issue here because the input is one snapshot where a
/// PID is unique. Orphans (missing parent) become roots, and cycles are cut by
/// a visited set with a depth limit.
pub fn process_tree_order(processes: &[ProcessSample]) -> Vec<ProcessNode<'_>> {
    use std::collections::{HashMap, HashSet};

    let by_pid: HashMap<u32, &ProcessSample> = processes
        .iter()
        .map(|process| (process.pid, process))
        .collect();
    let mut children: HashMap<u32, Vec<&ProcessSample>> = HashMap::new();
    let mut roots: Vec<&ProcessSample> = Vec::new();
    for process in processes {
        match process
            .ppid
            .filter(|parent| by_pid.contains_key(parent) && *parent != process.pid)
        {
            Some(parent) => children.entry(parent).or_default().push(process),
            None => roots.push(process),
        }
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));
    }
    roots.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));

    let mut output = Vec::with_capacity(processes.len());
    let mut visited = HashSet::new();
    fn walk<'a>(
        process: &'a ProcessSample,
        depth: usize,
        children: &HashMap<u32, Vec<&'a ProcessSample>>,
        visited: &mut HashSet<u32>,
        output: &mut Vec<ProcessNode<'a>>,
    ) {
        if depth > 64 || !visited.insert(process.pid) {
            return;
        }
        output.push(ProcessNode { depth, process });
        if let Some(list) = children.get(&process.pid) {
            for child in list {
                walk(child, depth + 1, children, visited, output);
            }
        }
    }
    for root in roots {
        walk(root, 0, &children, &mut visited, &mut output);
    }
    // A pure cycle has no root; emit its members once at depth 0.
    for process in processes {
        if !visited.contains(&process.pid) {
            walk(process, 0, &children, &mut visited, &mut output);
        }
    }
    output
}

/// Per-chip discovery summary for the sensor workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct SensorSourceSummary {
    pub chip: String,
    pub sensors: usize,
    pub available: usize,
    pub last_update_ms: Option<u64>,
    /// True when the newest reading is within the freshness window.
    pub fresh: bool,
    /// Number of distinct sysfs source paths.
    pub sources: usize,
}

/// Group sensors by chip with availability and freshness evidence.
pub fn sensor_source_summary(
    sensors: &[SensorReading],
    now_ms: u64,
    stale_after_ms: u64,
) -> Vec<SensorSourceSummary> {
    let mut grouped: std::collections::BTreeMap<&str, Vec<&SensorReading>> = Default::default();
    for sensor in sensors {
        grouped
            .entry(sensor.chip.as_str())
            .or_default()
            .push(sensor);
    }
    grouped
        .into_iter()
        .map(|(chip, readings)| {
            let available = readings
                .iter()
                .filter(|sensor| sensor.availability.is_available())
                .count();
            let last_update_ms = readings.iter().map(|sensor| sensor.timestamp_ms).max();
            let sources = readings
                .iter()
                .map(|sensor| sensor.source.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len();
            let fresh =
                last_update_ms.is_some_and(|at| now_ms.saturating_sub(at) <= stale_after_ms);
            SensorSourceSummary {
                chip: chip.to_string(),
                sensors: readings.len(),
                available,
                last_update_ms,
                fresh,
                sources,
            }
        })
        .collect()
}

/// True when a GPU sample carries at least one real telemetry value.
/// A valid 0 % utilization is telemetry; an all-`None` sample is not.
pub fn gpu_has_telemetry(sample: &GpuSample) -> bool {
    sample.utilization_percent.is_some()
        || sample.memory_utilization_percent.is_some()
        || sample.temperature_c.is_some()
        || sample.power_watts.is_some()
        || sample.vram_used_bytes.is_some()
        || sample.graphics_clock_hz.is_some()
}

/// Choose the GPU featured on the overview: the remembered device when it is
/// still present, otherwise the first adapter with available telemetry, and
/// only then the first adapter at all.
pub fn select_gpu<'a>(samples: &'a [GpuSample], preferred: Option<&str>) -> Option<&'a GpuSample> {
    if let Some(preferred) = preferred
        && let Some(found) = samples.iter().find(|sample| sample.id == preferred)
    {
        return Some(found);
    }
    samples
        .iter()
        .find(|sample| gpu_has_telemetry(sample))
        .or_else(|| samples.first())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SensorSort {
    #[default]
    Chip,
    Label,
    Category,
    Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProcessSort {
    #[default]
    Cpu,
    Memory,
    Name,
    Pid,
}

/// Interface state that is not persisted.
/// Why a list is empty, so the UI can distinguish missing data from filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyKind {
    None,
    NoData,
    NoMatches,
    /// The backing service (for example local storage) is unavailable.
    Unavailable,
}

#[derive(Debug, Clone)]
pub struct ViewState {
    pub page: Page,
    pub search: TextInput,
    pub favorites_only: bool,
    pub show_hidden: bool,
    pub favorite_sensors: HashSet<String>,
    pub hidden_sensors: HashSet<String>,
    pub sensor_sort: SensorSort,
    pub process_sort: ProcessSort,
    pub selected_disk: Option<String>,
    pub selected_gpu: Option<String>,
    pub selected_session: Option<i64>,
    pub sidebar_collapsed: bool,
    pub paused: bool,
    pub search_focused: bool,
    /// Zero-based page of the recording browser.
    pub history_page: usize,
    /// Whether the overview layout manager is open.
    pub dashboard_editing: bool,
    /// Two-step confirmation for deleting stored benchmark results.
    pub benchmark_delete_armed: bool,
    /// Inline workspace rename: (index, edited name).
    pub workspace_rename: Option<(usize, TextInput)>,
    /// Indices of benchmark results selected for comparison (max two).
    pub benchmark_compare: Vec<usize>,
    /// Inline recording name/description editor.
    pub session_edit: Option<SessionEdit>,
    /// Inline saved-snapshot name/description editor (reuses the same shape).
    pub snapshot_edit: Option<SessionEdit>,
    /// Name used when starting a new recording.
    pub recording_name: TextInput,
    pub recording_name_focused: bool,
    /// Ctrl+K command palette.
    pub command_palette_open: bool,
    pub command_query: String,
    pub command_index: usize,
    /// Logical processor selected in the topology view.
    pub selected_cpu: Option<u32>,
    /// Optional Diagnostics category filter.
    pub diagnostic_filter: Option<crate::diagnostics::DiagnosticCategory>,
    /// Optional chip filter for the sensor workspace.
    pub sensor_chip_filter: Option<String>,
    /// Show processes as a parent/child tree instead of a flat sorted list.
    pub process_tree: bool,
    /// Selected process identity (pid, start time in ms).
    pub selected_process: Option<(u32, u64)>,
    /// Sensor whose detailed inspector is open.
    pub selected_sensor: Option<String>,
    /// Interactive chart state keyed by a stable chart identifier.
    pub charts: HashMap<String, ChartViewState>,
    /// Collapsed nodes in the hardware topology tree.
    pub topology_collapsed: HashSet<String>,
    pub topology_selected: Option<String>,
    pub topology_filter: Option<crate::topology::TopologyKind>,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            page: Page::Overview,
            search: TextInput::default(),
            favorites_only: false,
            show_hidden: false,
            favorite_sensors: HashSet::new(),
            hidden_sensors: HashSet::new(),
            sensor_sort: SensorSort::Chip,
            process_sort: ProcessSort::Cpu,
            selected_disk: None,
            selected_gpu: None,
            selected_session: None,
            sidebar_collapsed: false,
            paused: false,
            search_focused: false,
            history_page: 0,
            dashboard_editing: false,
            benchmark_delete_armed: false,
            workspace_rename: None,
            benchmark_compare: Vec::new(),
            session_edit: None,
            snapshot_edit: None,
            recording_name: TextInput::new("Recording"),
            recording_name_focused: false,
            command_palette_open: false,
            command_query: String::new(),
            command_index: 0,
            selected_cpu: None,
            diagnostic_filter: None,
            sensor_chip_filter: None,
            process_tree: false,
            selected_process: None,
            selected_sensor: None,
            charts: HashMap::new(),
            topology_collapsed: HashSet::new(),
            topology_selected: None,
            topology_filter: None,
        }
    }
}

impl ViewState {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            favorite_sensors: settings.favorite_sensors.iter().cloned().collect(),
            hidden_sensors: settings.hidden_sensors.iter().cloned().collect(),
            sidebar_collapsed: settings.sidebar_collapsed,
            ..Self::default()
        }
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.hidden_sensors.contains(id)
    }

    pub fn is_favorite(&self, id: &str) -> bool {
        self.favorite_sensors.contains(id)
    }

    /// The identifier used before device-topology discriminators were added.
    /// Existing favorites keep working through this compatibility key.
    pub fn legacy_sensor_id(sensor: &SensorReading) -> String {
        format!(
            "{}:{}:{}",
            sensor.chip,
            sensor.category.label_key(),
            sensor.label
        )
    }

    pub fn sensor_is_favorite(&self, sensor: &SensorReading) -> bool {
        self.is_favorite(&sensor.id) || self.is_favorite(&Self::legacy_sensor_id(sensor))
    }

    pub fn sensor_is_hidden(&self, sensor: &SensorReading) -> bool {
        self.is_hidden(&sensor.id) || self.is_hidden(&Self::legacy_sensor_id(sensor))
    }

    /// Toggle a sensor favorite, migrating a legacy key when present.
    pub fn toggle_sensor_favorite(&mut self, sensor: &SensorReading) -> bool {
        let legacy = Self::legacy_sensor_id(sensor);
        let was_favorite = self.sensor_is_favorite(sensor);
        self.favorite_sensors.remove(&sensor.id);
        self.favorite_sensors.remove(&legacy);
        if !was_favorite {
            self.favorite_sensors.insert(sensor.id.clone());
        }
        !was_favorite
    }

    /// Toggle sensor visibility, migrating a legacy key when present.
    pub fn toggle_sensor_hidden(&mut self, sensor: &SensorReading) -> bool {
        let legacy = Self::legacy_sensor_id(sensor);
        let was_hidden = self.sensor_is_hidden(sensor);
        self.hidden_sensors.remove(&sensor.id);
        self.hidden_sensors.remove(&legacy);
        if !was_hidden {
            self.hidden_sensors.insert(sensor.id.clone());
        }
        !was_hidden
    }

    /// Toggle a favorite; returns its new state.
    pub fn toggle_favorite(&mut self, id: &str) -> bool {
        if self.favorite_sensors.remove(id) {
            false
        } else {
            self.favorite_sensors.insert(id.to_string());
            true
        }
    }

    /// Toggle visibility; returns true when now hidden.
    pub fn toggle_hidden(&mut self, id: &str) -> bool {
        if self.hidden_sensors.remove(id) {
            false
        } else {
            self.hidden_sensors.insert(id.to_string());
            true
        }
    }

    pub fn matches(&self, text: &str) -> bool {
        let needle = self.search.text.trim().to_lowercase();
        needle.is_empty() || text.to_lowercase().contains(&needle)
    }

    /// Sensors after search, hidden and favorite filters, then sorting.
    pub fn history_empty_kind(storage_available: bool, sessions: usize) -> EmptyKind {
        if !storage_available {
            EmptyKind::Unavailable
        } else if sessions == 0 {
            EmptyKind::NoData
        } else {
            EmptyKind::None
        }
    }

    pub fn sensor_empty_kind(&self, sensors: &[SensorReading]) -> EmptyKind {
        if sensors.is_empty() {
            EmptyKind::NoData
        } else if self.visible_sensors(sensors).is_empty() {
            EmptyKind::NoMatches
        } else {
            EmptyKind::None
        }
    }

    pub fn process_empty_kind(&self, processes: &[ProcessSample]) -> EmptyKind {
        if processes.is_empty() {
            EmptyKind::NoData
        } else if self.visible_processes(processes).is_empty() {
            EmptyKind::NoMatches
        } else {
            EmptyKind::None
        }
    }

    pub fn visible_sensors<'a>(&self, sensors: &'a [SensorReading]) -> Vec<&'a SensorReading> {
        let mut visible: Vec<&SensorReading> = sensors
            .iter()
            .filter(|sensor| self.show_hidden || !self.is_hidden(&sensor.id))
            .filter(|sensor| !self.favorites_only || self.is_favorite(&sensor.id))
            .filter(|sensor| self.matches(&sensor.label) || self.matches(&sensor.chip))
            .filter(|sensor| {
                self.sensor_chip_filter
                    .as_deref()
                    .is_none_or(|chip| sensor.chip == chip)
            })
            .collect();
        visible.sort_by(|a, b| match self.sensor_sort {
            SensorSort::Chip => a.chip.cmp(&b.chip).then_with(|| a.label.cmp(&b.label)),
            SensorSort::Label => a.label.cmp(&b.label),
            SensorSort::Category => a
                .category
                .label_key()
                .cmp(b.category.label_key())
                .then_with(|| a.label.cmp(&b.label)),
            SensorSort::Value => {
                // Unavailable values sort last instead of pretending to be zero.
                match (a.value, b.value) {
                    (Some(x), Some(y)) => y.total_cmp(&x),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.label.cmp(&b.label),
                }
            }
        });
        visible
    }

    /// Processes after search and sorting. A search term that is all digits
    /// also matches the PID.
    pub fn visible_processes<'a>(&self, processes: &'a [ProcessSample]) -> Vec<&'a ProcessSample> {
        let needle = self.search.text.trim().to_lowercase();
        let mut visible: Vec<&ProcessSample> = processes
            .iter()
            .filter(|process| {
                needle.is_empty()
                    || process.name.to_lowercase().contains(&needle)
                    || (needle.chars().all(|c| c.is_ascii_digit())
                        && process.pid.to_string().contains(&needle))
            })
            .collect();
        visible.sort_by(|a, b| match self.process_sort {
            ProcessSort::Cpu => b
                .cpu_percent
                .unwrap_or(-1.0)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.0)),
            ProcessSort::Memory => b.rss_bytes.unwrap_or(0).cmp(&a.rss_bytes.unwrap_or(0)),
            ProcessSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            ProcessSort::Pid => a.pid.cmp(&b.pid),
        });
        visible
    }

    pub fn chart_state(&self, id: &str) -> ChartViewState {
        let mut state = self.charts.get(id).cloned().unwrap_or_default();
        // Charts whose id is `group#member` share one pointer cursor while
        // keeping independent zoom, pan and freeze state.
        if let Some((group, _)) = id.split_once('#')
            && let Some(group_state) = self.charts.get(group)
        {
            state.hover = group_state.hover;
        }
        state
    }

    /// Update pointer inspection state; returns true when it changed.
    pub fn set_chart_hover(&mut self, id: &str, hover: Option<ChartHover>) -> bool {
        let key = id.split_once('#').map(|(group, _)| group).unwrap_or(id);
        let state = self.charts.entry(key.to_string()).or_default();
        if state.hover == hover {
            return false;
        }
        state.hover = hover;
        true
    }

    pub fn zoom_chart(&mut self, id: &str, full: (u64, u64), factor: f64) {
        let state = self.charts.entry(id.to_string()).or_default();
        let current = state.zoom.unwrap_or(full);
        state.zoom = Some(zoom_range(current, full, factor));
        state.frozen = true;
    }

    pub fn pan_chart(&mut self, id: &str, full: (u64, u64), direction: i8) {
        let state = self.charts.entry(id.to_string()).or_default();
        let current = state.zoom.unwrap_or(full);
        state.zoom = Some(pan_range(current, full, direction));
        state.frozen = true;
    }

    /// Freeze the visible range, or return to live mode.
    pub fn toggle_chart_freeze(&mut self, id: &str, full: (u64, u64)) {
        let state = self.charts.entry(id.to_string()).or_default();
        if state.frozen {
            state.frozen = false;
            state.zoom = None;
        } else {
            state.frozen = true;
            state.zoom = Some(state.zoom.unwrap_or(full));
        }
    }

    pub fn reset_chart(&mut self, id: &str) {
        self.charts.remove(id);
    }

    pub fn topology_is_collapsed(&self, id: &str) -> bool {
        self.topology_collapsed.contains(id)
    }

    pub fn toggle_topology_node(&mut self, id: &str) {
        if !self.topology_collapsed.remove(id) {
            self.topology_collapsed.insert(id.to_string());
        }
    }

    pub fn select_topology_node(&mut self, id: &str) {
        self.topology_selected = Some(id.to_string());
    }

    /// Cycle the process sort when the same column is activated again.
    pub fn activate_process_sort(&mut self, sort: ProcessSort) {
        self.process_sort = sort;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::snapshot::{SensorCategory, SensorReading};
    use crate::model::{Availability, Unit};

    fn sensor(id: &str, chip: &str, label: &str, value: Option<f64>) -> SensorReading {
        SensorReading {
            id: id.to_string(),
            chip: chip.to_string(),
            device: None,
            label: label.to_string(),
            category: SensorCategory::Temperature,
            unit: Unit::Celsius,
            availability: if value.is_some() {
                Availability::Available
            } else {
                Availability::Unsupported
            },
            value,
            source: "test".to_string(),
            timestamp_ms: 0,
        }
    }

    fn process(pid: u32, name: &str, cpu: Option<f64>, rss: Option<u64>) -> ProcessSample {
        ProcessSample {
            pid,
            name: name.to_string(),
            cpu_percent: cpu,
            rss_bytes: rss,
            ..Default::default()
        }
    }

    #[test]
    fn navigation_wraps_both_ways() {
        assert_eq!(Page::Settings.next(), Page::Overview);
        assert_eq!(Page::Overview.previous(), Page::Settings);
        assert_eq!(Page::ALL.len(), 23);
    }

    #[test]
    fn search_matches_label_or_chip_case_insensitively() {
        let state = ViewState {
            search: TextInput::new("core"),
            ..ViewState::default()
        };
        let sensors = vec![
            sensor("a", "coretemp", "Package id 0", Some(40.0)),
            sensor("b", "k10temp", "Tctl", Some(50.0)),
        ];
        let visible = state.visible_sensors(&sensors);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "a");
    }

    #[test]
    fn hidden_and_favorites_filters() {
        let mut state = ViewState::default();
        let sensors = vec![
            sensor("a", "chip", "A", Some(1.0)),
            sensor("b", "chip", "B", Some(2.0)),
        ];
        assert!(state.toggle_hidden("a"));
        assert_eq!(state.visible_sensors(&sensors).len(), 1);
        state.show_hidden = true;
        assert_eq!(state.visible_sensors(&sensors).len(), 2);
        assert!(state.toggle_favorite("b"));
        state.favorites_only = true;
        let visible = state.visible_sensors(&sensors);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "b");
        assert!(!state.toggle_hidden("a"));
        assert!(!state.is_hidden("a"));
    }

    #[test]
    fn legacy_favorites_survive_identity_upgrade() {
        let mut sensor = sensor(
            "spd5118@abc:temp:Temperature 1",
            "spd5118",
            "Temperature 1",
            Some(40.0),
        );
        sensor.category = SensorCategory::Temperature;
        let legacy = ViewState::legacy_sensor_id(&sensor);
        let mut state = ViewState::default();
        state.favorite_sensors.insert(legacy.clone());
        assert!(state.sensor_is_favorite(&sensor));
        // Toggling migrates the entry to the stable identifier.
        assert!(!state.toggle_sensor_favorite(&sensor));
        assert!(!state.favorite_sensors.contains(&legacy));
        assert!(!state.sensor_is_favorite(&sensor));
        assert!(state.toggle_sensor_favorite(&sensor));
        assert!(state.favorite_sensors.contains(&sensor.id));
    }

    #[test]
    fn alert_mapping_is_conservative() {
        let cpu = sensor("a", "k10temp", "Tctl", Some(70.0));
        assert_eq!(
            alert_metric_for_sensor(&cpu),
            Some(AlertMetric::CpuTemperature)
        );
        let gpu = sensor("b", "amdgpu", "edge", Some(60.0));
        assert_eq!(
            alert_metric_for_sensor(&gpu),
            Some(AlertMetric::GpuTemperature)
        );
        let nvme = sensor("c", "nvme", "Composite", Some(45.0));
        assert_eq!(
            alert_metric_for_sensor(&nvme),
            Some(AlertMetric::StorageTemperature)
        );
        let voltage = SensorReading {
            category: SensorCategory::Voltage,
            ..sensor("d", "chip", "vdd", Some(1.0))
        };
        assert_eq!(alert_metric_for_sensor(&voltage), None);
        let unknown_temp = sensor("e", "weird_chip", "mystery", Some(30.0));
        assert_eq!(alert_metric_for_sensor(&unknown_temp), None);
    }

    #[test]
    fn sensor_source_summary_reports_availability_and_freshness() {
        let now = 10_000u64;
        let mut sensors = vec![
            sensor("a", "coretemp", "Package", Some(40.0)),
            sensor("b", "coretemp", "Core 0", None),
            sensor("c", "nvme", "Composite", Some(35.0)),
        ];
        for reading in &mut sensors {
            reading.timestamp_ms = now;
        }
        let summary = sensor_source_summary(&sensors, now, 3_000);
        assert_eq!(summary.len(), 2);
        let coretemp = summary
            .iter()
            .find(|entry| entry.chip == "coretemp")
            .unwrap();
        assert_eq!(coretemp.sensors, 2);
        assert_eq!(coretemp.available, 1);
        assert_eq!(coretemp.sources, 1);
        assert!(coretemp.fresh);
        let nvme = summary.iter().find(|entry| entry.chip == "nvme").unwrap();
        assert_eq!(nvme.available, 1);

        for reading in &mut sensors {
            reading.timestamp_ms = 1_000;
        }
        assert!(
            sensor_source_summary(&sensors, now, 3_000)
                .iter()
                .all(|entry| !entry.fresh),
            "old readings are stale"
        );
        for reading in &mut sensors {
            reading.timestamp_ms = 0;
        }
        assert!(
            sensor_source_summary(&sensors, u64::MAX, 3_000)
                .iter()
                .all(|entry| !entry.fresh),
            "no timestamp means no freshness claim"
        );
    }

    #[test]
    fn chip_filter_narrows_visible_sensors() {
        let sensors = vec![
            sensor("a", "coretemp", "Package", Some(40.0)),
            sensor("b", "nvme", "Composite", Some(35.0)),
        ];
        let mut state = ViewState::default();
        assert_eq!(state.visible_sensors(&sensors).len(), 2);
        state.sensor_chip_filter = Some("coretemp".to_string());
        let visible = state.visible_sensors(&sensors);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].chip, "coretemp");
        state.sensor_chip_filter = None;
        assert_eq!(state.visible_sensors(&sensors).len(), 2);
    }

    #[test]
    fn empty_kinds_distinguish_no_data_from_no_matches() {
        let mut state = ViewState::default();
        assert_eq!(state.sensor_empty_kind(&[]), EmptyKind::NoData);
        let sensors = vec![sensor("a", "coretemp", "Package", Some(40.0))];
        assert_eq!(state.sensor_empty_kind(&sensors), EmptyKind::None);
        state.search.set_text("zzz");
        assert_eq!(state.sensor_empty_kind(&sensors), EmptyKind::NoMatches);

        let processes = vec![process(1, "alpha", Some(1.0), Some(1))];
        let mut state = ViewState::default();
        assert_eq!(state.process_empty_kind(&[]), EmptyKind::NoData);
        assert_eq!(state.process_empty_kind(&processes), EmptyKind::None);
        state.search.set_text("zzz");
        assert_eq!(state.process_empty_kind(&processes), EmptyKind::NoMatches);
    }

    #[test]
    fn history_empty_kind_distinguishes_unavailable_from_empty() {
        assert_eq!(
            ViewState::history_empty_kind(false, 0),
            EmptyKind::Unavailable
        );
        assert_eq!(ViewState::history_empty_kind(true, 0), EmptyKind::NoData);
        assert_eq!(ViewState::history_empty_kind(true, 3), EmptyKind::None);
    }

    #[test]
    fn value_sort_puts_unavailable_last() {
        let state = ViewState {
            sensor_sort: SensorSort::Value,
            ..ViewState::default()
        };
        let sensors = vec![
            sensor("none", "chip", "Missing", None),
            sensor("low", "chip", "Low", Some(10.0)),
            sensor("high", "chip", "High", Some(90.0)),
        ];
        let ids: Vec<&str> = state
            .visible_sensors(&sensors)
            .iter()
            .map(|sensor| sensor.id.as_str())
            .collect();
        assert_eq!(ids, vec!["high", "low", "none"]);
    }

    #[test]
    fn process_search_by_name_and_pid_and_sorting() {
        let mut state = ViewState::default();
        let processes = vec![
            process(100, "alpha", Some(5.0), Some(10)),
            process(200, "beta", Some(50.0), Some(20)),
            process(300, "gamma", None, None),
        ];
        let ids: Vec<u32> = state
            .visible_processes(&processes)
            .iter()
            .map(|p| p.pid)
            .collect();
        assert_eq!(ids, vec![200, 100, 300], "highest CPU first, unknown last");
        state.search.set_text("bet");
        assert_eq!(state.visible_processes(&processes)[0].pid, 200);
        state.search.set_text("30");
        assert_eq!(state.visible_processes(&processes)[0].pid, 300);
        state.search.set_text("");
        state.activate_process_sort(ProcessSort::Memory);
        assert_eq!(state.visible_processes(&processes)[0].pid, 200);
        state.activate_process_sort(ProcessSort::Name);
        assert_eq!(state.visible_processes(&processes)[0].pid, 100);
        state.activate_process_sort(ProcessSort::Pid);
        assert_eq!(state.visible_processes(&processes)[0].pid, 100);
    }

    fn gpu(id: &str, utilization: Option<f64>) -> GpuSample {
        GpuSample {
            id: id.to_string(),
            utilization_percent: utilization,
            ..Default::default()
        }
    }

    fn proc(pid: u32, ppid: Option<u32>, name: &str) -> ProcessSample {
        ProcessSample {
            pid,
            ppid,
            name: name.to_string(),
            ..ProcessSample::default()
        }
    }

    #[test]
    fn process_tree_orders_parents_before_children() {
        let processes = vec![
            proc(1, None, "init"),
            proc(10, Some(1), "b-service"),
            proc(11, Some(1), "a-service"),
            proc(100, Some(10), "worker"),
            proc(200, Some(999), "orphan"),
        ];
        let order = process_tree_order(&processes);
        let flattened: Vec<(u32, usize)> = order
            .iter()
            .map(|node| (node.process.pid, node.depth))
            .collect();
        assert_eq!(
            flattened,
            vec![(1, 0), (11, 1), (10, 1), (100, 2), (200, 0)]
        );
        assert_eq!(order.len(), processes.len(), "every process appears once");
    }

    #[test]
    fn process_tree_handles_cycles_and_self_parents() {
        let processes = vec![
            proc(5, Some(6), "a"),
            proc(6, Some(5), "b"),
            proc(7, Some(7), "self"),
        ];
        let order = process_tree_order(&processes);
        let pids: Vec<u32> = order.iter().map(|node| node.process.pid).collect();
        assert_eq!(pids.len(), 3);
        for pid in [5, 6, 7] {
            assert_eq!(pids.iter().filter(|value| **value == pid).count(), 1);
        }
    }

    #[test]
    fn gpu_selection_prefers_remembered_then_available_telemetry() {
        let samples = vec![gpu("pci:suspended", None), gpu("pci:igpu", Some(0.0))];
        assert_eq!(select_gpu(&samples, None).unwrap().id, "pci:igpu");
        assert_eq!(
            select_gpu(&samples, Some("pci:suspended")).unwrap().id,
            "pci:suspended"
        );
        assert_eq!(
            select_gpu(&samples, Some("pci:gone")).unwrap().id,
            "pci:igpu"
        );
        let all_unavailable = vec![gpu("a", None), gpu("b", None)];
        assert_eq!(select_gpu(&all_unavailable, None).unwrap().id, "a");
        assert!(select_gpu(&[], None).is_none());
    }

    #[test]
    fn zero_utilization_is_telemetry_but_all_none_is_not() {
        assert!(gpu_has_telemetry(&gpu("a", Some(0.0))));
        assert!(!gpu_has_telemetry(&gpu("a", None)));
    }

    #[test]
    fn text_input_handles_unicode_boundaries() {
        let mut input = TextInput::new("șți");
        assert_eq!(input.cursor, "șți".len());
        input.move_left(false);
        assert_eq!(&input.text[input.cursor..], "i");
        input.move_left(false);
        assert_eq!(&input.text[input.cursor..], "ți");
        input.backspace();
        assert_eq!(input.text, "ți");
        input.home(false);
        assert_eq!(input.cursor, 0);
        input.delete();
        assert_eq!(input.text, "i");
        input.end(false);
        input.insert("ăâî");
        assert_eq!(input.text, "iăâî");
    }

    #[test]
    fn text_input_selection_cut_copy_paste() {
        let mut input = TextInput::new("HardwareScope");
        input.home(false);
        for _ in 0..8 {
            input.move_right(true);
        }
        assert_eq!(input.selected_text(), Some("Hardware"));
        assert_eq!(input.copy(), Some("Hardware".to_string()));
        let cut = input.cut().unwrap();
        assert_eq!(cut, "Hardware");
        assert_eq!(input.text, "Scope");
        input.paste("Monitor");
        assert_eq!(input.text, "MonitorScope");
        input.select_all();
        assert!(input.has_selection());
        input.insert("x");
        assert_eq!(input.text, "x");
    }

    #[test]
    fn text_input_range_replacement_is_boundary_safe() {
        let mut input = TextInput::new("Hardware ăâîșț");
        let removed = input.replace_range(9, 9 + "ăâ".len(), "XX");
        assert_eq!(removed, "ăâ");
        assert_eq!(input.text, "Hardware XXîșț");
        assert_eq!(input.cursor, 11);
        // Mid-character bounds clamp to the preceding boundary.
        input.replace_range(10, 11, "Y");
        assert!(input.text.is_char_boundary(input.cursor));
        // Reversed range is normalized.
        let mut reversed = TextInput::new("abcdef");
        reversed.replace_range(4, 2, "-");
        assert_eq!(reversed.text, "ab-ef");
    }

    #[test]
    fn utf16_selection_matches_the_stored_selection() {
        let mut input = TextInput::new("a😀șb");
        input.home(false);
        input.move_right(false); // after "a"
        input.move_right(true); // select the emoji (2 UTF-16 units)
        let (range, reversed) = input.utf16_selection();
        assert_eq!(range, 1..3);
        assert!(!reversed);
        input.home(false);
        input.select_all();
        assert_eq!(input.utf16_selection().0, 0..5);
        input.anchor = None;
        input.cursor = 0;
        assert_eq!(input.utf16_selection().0, 0..0);
    }

    #[test]
    fn text_input_replaces_selection_and_handles_empty() {
        let mut input = TextInput::default();
        input.backspace();
        input.delete();
        assert_eq!(input.text, "");
        input.insert("abc");
        input.move_left(true);
        input.move_left(true);
        assert_eq!(input.selected_text(), Some("bc"));
        input.insert("X");
        assert_eq!(input.text, "aX");
        assert_eq!(input.selection(), None);
    }

    #[test]
    fn topology_tree_state_toggles_and_selects() {
        let mut state = ViewState::default();
        assert!(!state.topology_is_collapsed("cpu"));
        state.toggle_topology_node("cpu");
        assert!(state.topology_is_collapsed("cpu"));
        state.toggle_topology_node("cpu");
        assert!(!state.topology_is_collapsed("cpu"));
        state.select_topology_node("cpu-core-0-0");
        assert_eq!(state.topology_selected.as_deref(), Some("cpu-core-0-0"));
    }

    #[test]
    fn linked_charts_share_only_the_pointer_cursor() {
        let mut state = ViewState::default();
        let hover = Some(ChartHover {
            fraction: 0.25,
            timestamp_ms: 2500,
        });
        assert!(state.set_chart_hover("investigation#temp", hover));
        assert_eq!(state.chart_state("investigation#usage").hover, hover);
        assert_eq!(state.chart_state("other").hover, None);
        state.zoom_chart("investigation#temp", (0, 10_000), 0.5);
        assert!(state.chart_state("investigation#temp").zoom.is_some());
        assert_eq!(state.chart_state("investigation#usage").zoom, None);
    }

    #[test]
    fn chart_zoom_and_pan_stay_inside_the_data_range() {
        let full = (1_000u64, 101_000u64); // 100 s
        let zoomed = zoom_range(full, full, 0.5);
        assert_eq!(zoomed.1 - zoomed.0, 50_000);
        assert!(zoomed.0 >= full.0 && zoomed.1 <= full.1);
        let zoomed_more = zoom_range(zoomed, full, 0.5);
        assert_eq!(zoomed_more.1 - zoomed_more.0, 25_000);
        // Cannot zoom below the minimum span.
        let tiny = zoom_range((50_000, 51_000), full, 0.01);
        assert_eq!(tiny.1 - tiny.0, MIN_CHART_SPAN_MS);
        // Zooming out stops at the full range.
        let out = zoom_range(zoomed, full, 10.0);
        assert_eq!(out, full);
        // Panning clamps at both edges.
        let at_start = pan_range((full.0, full.0 + 10_000), full, -1);
        assert_eq!(at_start.0, full.0);
        let at_end = pan_range((full.1 - 10_000, full.1), full, 1);
        assert_eq!(at_end.1, full.1);
        let middle = pan_range((40_000, 60_000), full, 1);
        assert_eq!(middle, (45_000, 65_000));
    }

    #[test]
    fn chart_state_tracks_hover_freeze_and_reset() {
        let mut state = ViewState::default();
        let full = (0u64, 10_000u64);
        assert!(state.set_chart_hover(
            "cpu",
            Some(ChartHover {
                fraction: 0.5,
                timestamp_ms: 5000
            })
        ));
        // The first call above actually changed from None; correct it:
        state.charts.clear();
        assert!(state.set_chart_hover(
            "cpu",
            Some(ChartHover {
                fraction: 0.5,
                timestamp_ms: 5000
            })
        ));
        assert!(!state.set_chart_hover(
            "cpu",
            Some(ChartHover {
                fraction: 0.5,
                timestamp_ms: 5000
            })
        ));
        state.toggle_chart_freeze("cpu", full);
        assert!(state.chart_state("cpu").frozen);
        assert_eq!(state.chart_state("cpu").zoom, Some(full));
        state.toggle_chart_freeze("cpu", full);
        assert!(!state.chart_state("cpu").frozen);
        assert_eq!(state.chart_state("cpu").zoom, None);
        state.zoom_chart("cpu", full, 0.5);
        assert!(state.chart_state("cpu").frozen);
        state.reset_chart("cpu");
        assert_eq!(state.chart_state("cpu"), ChartViewState::default());
    }

    #[test]
    fn settings_restore_persisted_preferences() {
        let settings = Settings {
            favorite_sensors: vec!["x".to_string()],
            hidden_sensors: vec!["y".to_string()],
            sidebar_collapsed: true,
            ..Settings::default()
        };
        let state = ViewState::from_settings(&settings);
        assert!(state.is_favorite("x"));
        assert!(state.is_hidden("y"));
        assert!(state.sidebar_collapsed);
    }
}
