//! Evidence-based hardware health profiles.
//!
//! A profile records what was observed, how it was obtained and what could not
//! be measured. It deliberately has no composite score and makes no failure
//! prediction. Device-reported failure indicators are kept separate from
//! statistical or heuristic attention states.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::incident::bounded_text;
use crate::model::Availability;
use crate::model::devices::SmartData;
use crate::model::snapshot::{Inventory, SensorCategory, Snapshot};

pub const MAX_HEALTH_COMPONENTS: usize = 256;
pub const MAX_HEALTH_EVIDENCE: usize = 32;
pub const MAX_HEALTH_MISSING: usize = 32;
pub const MAX_HEALTH_PROFILE_BYTES: usize = 4 * 1024 * 1024;

/// Ordered from best to most severe so the overall state is the maximum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Healthy,
    Unsupported,
    Unknown,
    Attention,
    Degraded,
    Critical,
}

impl HealthState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
            Self::Attention => "attention",
            Self::Degraded => "degraded",
            Self::Critical => "critical",
        }
    }

    pub fn from_storage_str(text: &str) -> Self {
        match text {
            "healthy" => Self::Healthy,
            "unsupported" => Self::Unsupported,
            "attention" => Self::Attention,
            "degraded" => Self::Degraded,
            "critical" => Self::Critical,
            _ => Self::Unknown,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Healthy => "health.healthy",
            Self::Unsupported => "health.unsupported",
            Self::Unknown => "health.unknown",
            Self::Attention => "health.attention",
            Self::Degraded => "health.degraded",
            Self::Critical => "health.critical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    Cpu,
    Gpu,
    Memory,
    Storage,
    Battery,
    Network,
    Usb,
    Pcie,
    Sensors,
    Power,
    Collector,
}

impl ComponentKind {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Cpu => "health.component.cpu",
            Self::Gpu => "health.component.gpu",
            Self::Memory => "health.component.memory",
            Self::Storage => "health.component.storage",
            Self::Battery => "health.component.battery",
            Self::Network => "health.component.network",
            Self::Usb => "health.component.usb",
            Self::Pcie => "health.component.pcie",
            Self::Sensors => "health.component.sensors",
            Self::Power => "health.component.power",
            Self::Collector => "health.component.collector",
        }
    }
}

/// How an evidence value was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceNature {
    Measured,
    Derived,
    Estimated,
    HardwareReported,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthEvidence {
    pub id: String,
    pub nature: EvidenceNature,
    pub metric: String,
    pub value: Option<f64>,
    pub unit: Option<String>,
    pub text: String,
    pub source: String,
    pub availability: Availability,
}

impl HealthEvidence {
    pub fn new(
        nature: EvidenceNature,
        metric: impl Into<String>,
        text: impl Into<String>,
        source: impl Into<String>,
        availability: Availability,
    ) -> Self {
        let metric = bounded_text(metric.into());
        let text = bounded_text(text.into());
        let source = bounded_text(source.into());
        let id = stable_id(
            "health-evidence",
            &[&metric, &text, &source, availability.as_str()],
        );
        Self {
            id,
            nature,
            metric,
            value: None,
            unit: None,
            text,
            source,
            availability,
        }
    }

    pub fn with_value(mut self, value: Option<f64>, unit: Option<&str>) -> Self {
        self.value = value.filter(|value| value.is_finite());
        self.unit = unit.map(|unit| bounded_text(unit.to_string()));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentHealth {
    pub id: String,
    pub kind: ComponentKind,
    pub label: String,
    pub state: HealthState,
    pub evidence: Vec<HealthEvidence>,
    pub missing: Vec<String>,
    pub limitations: Vec<String>,
}

impl ComponentHealth {
    pub fn new(id: impl Into<String>, kind: ComponentKind, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            label: bounded_text(label.into()),
            state: HealthState::Unknown,
            evidence: Vec::new(),
            missing: Vec::new(),
            limitations: Vec::new(),
        }
    }

    pub fn with_state(mut self, state: HealthState) -> Self {
        self.state = state;
        self
    }

    pub fn add_evidence(&mut self, evidence: HealthEvidence) {
        if self.evidence.len() < MAX_HEALTH_EVIDENCE
            && !self.evidence.iter().any(|item| item.id == evidence.id)
        {
            self.evidence.push(evidence);
        }
    }

    pub fn add_missing(&mut self, text: impl Into<String>) {
        if self.missing.len() < MAX_HEALTH_MISSING {
            let text = bounded_text(text.into());
            if !self.missing.contains(&text) {
                self.missing.push(text);
            }
        }
    }

    pub fn add_limitation(&mut self, text: impl Into<String>) {
        let text = bounded_text(text.into());
        if !self.limitations.contains(&text) {
            self.limitations.push(text);
        }
    }
}

/// One longitudinal health observation set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthProfile {
    pub id: String,
    pub created_at_ms: u64,
    pub session_id: Option<i64>,
    pub app_version: String,
    pub components: Vec<ComponentHealth>,
    pub limitations: Vec<String>,
}

impl HealthProfile {
    pub fn new(
        created_at_ms: u64,
        session_id: Option<i64>,
        app_version: impl Into<String>,
        mut components: Vec<ComponentHealth>,
    ) -> Self {
        components.truncate(MAX_HEALTH_COMPONENTS);
        let mut ids: Vec<&str> = components
            .iter()
            .map(|component| component.id.as_str())
            .collect();
        ids.sort();
        let id = stable_id("health", &[&created_at_ms.to_string(), &ids.join("|")]);
        Self {
            id,
            created_at_ms,
            session_id,
            app_version: bounded_text(app_version.into()),
            components,
            limitations: Vec::new(),
        }
    }

    pub fn overall_state(&self) -> HealthState {
        self.components
            .iter()
            .map(|component| component.state)
            .max()
            .unwrap_or(HealthState::Unknown)
    }

    pub fn component(&self, id: &str) -> Option<&ComponentHealth> {
        self.components.iter().find(|component| component.id == id)
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        if text.len() > MAX_HEALTH_PROFILE_BYTES {
            return Err("health profile exceeds the size limit".to_string());
        }
        let profile: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        profile.validate()?;
        Ok(profile)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() || self.id.chars().count() > 256 {
            return Err("invalid health profile id".to_string());
        }
        if self.components.len() > MAX_HEALTH_COMPONENTS {
            return Err("too many health components".to_string());
        }
        for component in &self.components {
            if component.id.chars().count() > 256
                || component.evidence.len() > MAX_HEALTH_EVIDENCE
                || component.missing.len() > MAX_HEALTH_MISSING
            {
                return Err(format!("invalid health component {}", component.id));
            }
            for evidence in &component.evidence {
                if evidence.value.is_some_and(|value| !value.is_finite()) {
                    return Err("non-finite health evidence".to_string());
                }
                if evidence.text.chars().count() > crate::incident::MAX_TEXT_CHARS {
                    return Err("health evidence text exceeds the limit".to_string());
                }
            }
        }
        Ok(())
    }
}

/// Result of comparing two profiles. It never predicts imminent failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthProfileDelta {
    pub from_id: String,
    pub to_id: String,
    pub from_state: HealthState,
    pub to_state: HealthState,
    pub components: Vec<ComponentHealthDelta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthChange {
    New,
    Removed,
    Improved,
    Worsened,
    Unchanged,
}

impl HealthChange {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::New => "health.change.new",
            Self::Removed => "health.change.removed",
            Self::Improved => "health.change.improved",
            Self::Worsened => "health.change.worsened",
            Self::Unchanged => "health.change.unchanged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentHealthDelta {
    pub id: String,
    pub label: String,
    pub before: Option<HealthState>,
    pub after: Option<HealthState>,
    pub change: HealthChange,
}

pub fn compare_profiles(before: &HealthProfile, after: &HealthProfile) -> HealthProfileDelta {
    let before_map: HashMap<&str, &ComponentHealth> = before
        .components
        .iter()
        .map(|component| (component.id.as_str(), component))
        .collect();
    let after_map: HashMap<&str, &ComponentHealth> = after
        .components
        .iter()
        .map(|component| (component.id.as_str(), component))
        .collect();
    let mut ids: Vec<&str> = before_map
        .keys()
        .copied()
        .chain(after_map.keys().copied())
        .collect();
    ids.sort();
    ids.dedup();
    let components = ids
        .into_iter()
        .map(|id| {
            let old = before_map.get(id).copied();
            let new = after_map.get(id).copied();
            let change = match (old, new) {
                (None, Some(_)) => HealthChange::New,
                (Some(_), None) => HealthChange::Removed,
                (Some(old), Some(new)) => match new.state.cmp(&old.state) {
                    std::cmp::Ordering::Greater => HealthChange::Worsened,
                    std::cmp::Ordering::Less => HealthChange::Improved,
                    std::cmp::Ordering::Equal => HealthChange::Unchanged,
                },
                (None, None) => HealthChange::Unchanged,
            };
            ComponentHealthDelta {
                id: id.to_string(),
                label: new
                    .or(old)
                    .map(|component| component.label.clone())
                    .unwrap_or_else(|| id.to_string()),
                before: old.map(|component| component.state),
                after: new.map(|component| component.state),
                change,
            }
        })
        .collect();
    HealthProfileDelta {
        from_id: before.id.clone(),
        to_id: after.id.clone(),
        from_state: before.overall_state(),
        to_state: after.overall_state(),
        components,
    }
}

/// Inspect all currently supported health sources read-only.
pub fn inspect(
    inventory: &Inventory,
    snapshot: &Snapshot,
    smart: &HashMap<String, SmartData>,
    session_id: Option<i64>,
) -> HealthProfile {
    let mut components = Vec::new();
    components.push(cpu_health(inventory, snapshot));
    components.extend(gpu_health(snapshot));
    components.push(memory_health(inventory, snapshot));
    components.extend(storage_health(snapshot, smart));
    components.extend(filesystem_health(inventory));
    components.extend(battery_health(snapshot));
    components.push(network_health(inventory, snapshot));
    components.push(usb_health(inventory));
    components.push(pcie_health(inventory));
    components.push(sensor_health(snapshot));
    components.extend(collector_health(snapshot));
    let mut profile = HealthProfile::new(
        snapshot.sampled_at_ms,
        session_id,
        crate::VERSION,
        components,
    );
    profile.limitations.push(
        "Health states summarize available evidence; they are not failure predictions".to_string(),
    );
    if inventory.memory_devices.availability != Availability::Available {
        profile
            .limitations
            .push("SMBIOS memory-device details are not fully available".to_string());
    }
    profile
}

fn cpu_health(inventory: &Inventory, snapshot: &Snapshot) -> ComponentHealth {
    let mut component = ComponentHealth::new(
        "cpu",
        ComponentKind::Cpu,
        inventory
            .cpu
            .model_name
            .clone()
            .unwrap_or_else(|| "CPU".to_string()),
    );
    let temperatures: Vec<f64> = snapshot
        .sensors
        .iter()
        .filter(|sensor| sensor.category == SensorCategory::Temperature)
        .filter(|sensor| {
            matches!(
                sensor.chip.as_str(),
                "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" | "x86_pkg_temp"
            )
        })
        .filter_map(|sensor| sensor.value)
        .collect();
    let max_temperature = temperatures.iter().copied().reduce(f64::max);
    let throttle_delta = snapshot.throttling.package_delta.unwrap_or(0)
        + snapshot
            .throttling
            .per_core
            .iter()
            .filter_map(|core| core.delta)
            .sum::<u64>();
    let mut state = HealthState::Unknown;
    if let Some(temperature) = max_temperature {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::Measured,
                "cpu.temperature.max",
                format!("maximum CPU temperature {temperature:.1} C"),
                "hwmon",
                Availability::Available,
            )
            .with_value(Some(temperature), Some("C")),
        );
        state = if temperature >= 85.0 {
            HealthState::Attention
        } else {
            HealthState::Healthy
        };
    } else {
        component.add_missing("CPU temperature sensor");
    }
    if snapshot.throttling.availability == Availability::Available {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "cpu.throttle.delta",
                format!("thermal throttle counter delta {throttle_delta}"),
                "cpu_diag",
                Availability::Available,
            )
            .with_value(Some(throttle_delta as f64), Some("count")),
        );
        if throttle_delta > 0 {
            state = state.max(HealthState::Attention);
            component.add_limitation(
                "A throttle counter confirms throttling occurred, not its cause".to_string(),
            );
        }
    } else {
        component.add_missing("Kernel thermal-throttle counter");
    }
    if let Some(usage) = snapshot.cpu.total_usage_percent {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::Derived,
                "cpu.usage.total",
                format!("CPU utilization {usage:.1} %"),
                "/proc/stat",
                Availability::Available,
            )
            .with_value(Some(usage), Some("%")),
        );
    }
    if let Some(preference) = &inventory.cpu.energy_performance_preference {
        component.add_evidence(HealthEvidence::new(
            EvidenceNature::HardwareReported,
            "cpu.energy_performance_preference",
            preference.clone(),
            "cpufreq",
            Availability::Available,
        ));
    } else {
        component.add_missing("Energy-performance preference");
    }
    if inventory.cpu.hardware_max_frequency_hz.is_some()
        || inventory.cpu.hardware_min_frequency_hz.is_some()
    {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "cpu.frequency.hardware_limit",
                format!(
                    "hardware limits {}",
                    frequency_pair(
                        inventory.cpu.hardware_min_frequency_hz,
                        inventory.cpu.hardware_max_frequency_hz
                    )
                ),
                "cpufreq",
                Availability::Available,
            )
            .with_value(inventory.cpu.hardware_max_frequency_hz, Some("Hz")),
        );
    } else {
        component.add_missing("Advertised CPU frequency limits");
    }
    if inventory.cpu.scaling_max_frequency_hz.is_some()
        || inventory.cpu.scaling_min_frequency_hz.is_some()
    {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "cpu.frequency.scaling_limit",
                format!(
                    "configured scaling limits {}",
                    frequency_pair(
                        inventory.cpu.scaling_min_frequency_hz,
                        inventory.cpu.scaling_max_frequency_hz
                    )
                ),
                "cpufreq",
                Availability::Available,
            )
            .with_value(inventory.cpu.scaling_max_frequency_hz, Some("Hz")),
        );
    }
    if let Some(base) = inventory.cpu.base_frequency_hz {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "cpu.frequency.base",
                format!("base frequency {base:.0} Hz"),
                "cpufreq",
                Availability::Available,
            )
            .with_value(Some(base), Some("Hz")),
        );
    }
    if !inventory.cpu.available_frequencies_hz.is_empty() {
        component.add_evidence(HealthEvidence::new(
            EvidenceNature::HardwareReported,
            "cpu.frequency.available_steps",
            format!(
                "{} advertised frequency step(s)",
                inventory.cpu.available_frequencies_hz.len()
            ),
            "cpufreq",
            Availability::Available,
        ));
    }
    for cooling in snapshot.cooling_devices.iter().take(8) {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "thermal.cooling",
                format!(
                    "{} state {:?}/{:?}",
                    cooling.kind, cooling.current_state, cooling.max_state
                ),
                &cooling.source,
                cooling.availability,
            )
            .with_value(cooling.utilization_percent(), Some("%")),
        );
    }
    if snapshot.cooling_devices.is_empty() {
        component.add_missing("Thermal cooling devices");
    }
    if snapshot.power_domains.is_empty() {
        component.add_missing("CPU package power domain");
    }
    component.with_state(state)
}

fn gpu_health(snapshot: &Snapshot) -> Vec<ComponentHealth> {
    if snapshot.gpus.is_empty() {
        let mut component = ComponentHealth::new("gpu", ComponentKind::Gpu, "GPU");
        component
            .missing
            .push("No GPU telemetry was discovered".to_string());
        return vec![component.with_state(HealthState::Unsupported)];
    }
    snapshot
        .gpus
        .iter()
        .map(|gpu| {
            let mut component = ComponentHealth::new(
                format!("gpu-{}", gpu.id),
                ComponentKind::Gpu,
                gpu.id.clone(),
            );
            if !snapshot.gpu_fresh {
                component.add_limitation("GPU telemetry is stale for this snapshot".to_string());
                return component.with_state(HealthState::Unknown);
            }
            let mut state = HealthState::Unknown;
            if let Some(nvml) = &snapshot.gpu_nvml_status {
                component.add_evidence(HealthEvidence::new(
                    if nvml == "available" {
                        EvidenceNature::HardwareReported
                    } else {
                        EvidenceNature::Unavailable
                    },
                    "gpu.nvml",
                    nvml.clone(),
                    "NVML",
                    if nvml == "available" {
                        Availability::Available
                    } else {
                        Availability::TemporarilyUnavailable
                    },
                ));
            }
            if let Some(temperature) = gpu.temperature_c {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "gpu.temperature",
                        format!("GPU temperature {temperature:.1} C"),
                        &gpu.source,
                        Availability::Available,
                    )
                    .with_value(Some(temperature), Some("C")),
                );
                state = if temperature >= 85.0 {
                    HealthState::Attention
                } else {
                    HealthState::Healthy
                };
            } else {
                component.add_missing("GPU temperature");
            }
            if let Some(hotspot) = gpu.hotspot_c {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "gpu.hotspot",
                        format!("GPU hotspot {hotspot:.1} C"),
                        &gpu.source,
                        Availability::Available,
                    )
                    .with_value(Some(hotspot), Some("C")),
                );
                if hotspot >= 95.0 {
                    state = state.max(HealthState::Attention);
                }
            }
            if let Some(utilization) = gpu.utilization_percent {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "gpu.utilization",
                        format!("GPU utilization {utilization:.1} %"),
                        &gpu.source,
                        Availability::Available,
                    )
                    .with_value(Some(utilization), Some("%")),
                );
            }
            if let Some(power) = gpu.power_watts {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "gpu.power",
                        format!("GPU power {power:.2} W"),
                        &gpu.source,
                        Availability::Available,
                    )
                    .with_value(Some(power), Some("W")),
                );
            }
            if gpu.engine_utilization.availability == Availability::Available {
                for (metric, label, value) in [
                    (
                        "gpu.encoder.utilization",
                        "encoder",
                        gpu.engine_utilization.encoder_percent,
                    ),
                    (
                        "gpu.decoder.utilization",
                        "decoder",
                        gpu.engine_utilization.decoder_percent,
                    ),
                ] {
                    if let Some(value) = value {
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::Measured,
                                metric,
                                format!("GPU {label} utilization {value:.1} %"),
                                &gpu.engine_utilization.source,
                                Availability::Available,
                            )
                            .with_value(Some(value), Some("%")),
                        );
                    }
                }
            } else {
                component.add_missing(format!(
                    "GPU engine-specific utilization ({:?})",
                    gpu.engine_utilization.availability
                ));
            }
            if gpu.throttle.availability == Availability::Available {
                if gpu.throttle.throttled {
                    state = state.max(HealthState::Attention);
                    for reason in &gpu.throttle.reasons {
                        component.add_evidence(HealthEvidence::new(
                            EvidenceNature::HardwareReported,
                            format!("gpu.throttle.{}", reason.slug()),
                            format!("GPU throttle reason {}", reason.slug()),
                            &gpu.throttle.source,
                            Availability::Available,
                        ));
                    }
                } else {
                    component.add_evidence(HealthEvidence::new(
                        EvidenceNature::HardwareReported,
                        "gpu.throttle.none",
                        "no active GPU throttle reason",
                        &gpu.throttle.source,
                        Availability::Available,
                    ));
                }
                if gpu.throttle.unknown_bits != 0 {
                    component.add_limitation(format!(
                        "Unknown GPU throttle bits: {:#x}",
                        gpu.throttle.unknown_bits
                    ));
                }
                if gpu.throttle.thermal_reason() {
                    component.add_limitation(
                        "Hardware reported a thermal throttle reason; this is evidence, not a measured cause"
                            .to_string(),
                    );
                }
            } else {
                component.add_missing(format!(
                    "GPU throttle reasons ({:?})",
                    gpu.throttle.availability
                ));
            }
            if gpu.power_limits.availability == Availability::Available {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::HardwareReported,
                        "gpu.power.limit",
                        format!(
                            "configured {:?} W, enforced {:?} W, range {:?}..{:?} W",
                            gpu.power_limits.configured_watts,
                            gpu.power_limits.enforced_watts,
                            gpu.power_limits.minimum_watts,
                            gpu.power_limits.maximum_watts
                        ),
                        &gpu.power_limits.source,
                        Availability::Available,
                    )
                    .with_value(gpu.power_limits.configured_watts, Some("W")),
                );
            } else {
                component.add_missing(format!(
                    "GPU power limits ({:?})",
                    gpu.power_limits.availability
                ));
            }
            if gpu.thermal_limits.availability == Availability::Available {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::HardwareReported,
                        "gpu.thermal.limit",
                        format!(
                            "slowdown {:?} C, shutdown {:?} C, GPU max {:?} C",
                            gpu.thermal_limits.slowdown_c,
                            gpu.thermal_limits.shutdown_c,
                            gpu.thermal_limits.gpu_max_c
                        ),
                        &gpu.thermal_limits.source,
                        Availability::Available,
                    )
                    .with_value(gpu.thermal_limits.slowdown_c, Some("C")),
                );
                if let (Some(temperature), Some(slowdown)) =
                    (gpu.temperature_c, gpu.thermal_limits.slowdown_c)
                    && temperature >= slowdown
                {
                    state = state.max(HealthState::Attention);
                    component.add_limitation(
                        "GPU temperature reached the vendor-reported slowdown threshold"
                            .to_string(),
                    );
                }
            } else {
                component.add_missing(format!(
                    "GPU thermal thresholds ({:?})",
                    gpu.thermal_limits.availability
                ));
            }
            if gpu.ecc.availability == Availability::Available {
                if let Some(enabled) = gpu.ecc.currently_enabled {
                    component.add_evidence(HealthEvidence::new(
                        EvidenceNature::HardwareReported,
                        "gpu.ecc.enabled",
                        format!("ECC enabled: {enabled}"),
                        &gpu.ecc.source,
                        Availability::Available,
                    ));
                }
                for (metric, label, value) in [
                    (
                        "gpu.ecc.corrected_volatile",
                        "corrected volatile ECC errors",
                        gpu.ecc.corrected_volatile,
                    ),
                    (
                        "gpu.ecc.uncorrected_volatile",
                        "uncorrected volatile ECC errors",
                        gpu.ecc.uncorrected_volatile,
                    ),
                    (
                        "gpu.ecc.corrected_aggregate",
                        "corrected aggregate ECC errors",
                        gpu.ecc.corrected_aggregate,
                    ),
                    (
                        "gpu.ecc.uncorrected_aggregate",
                        "uncorrected aggregate ECC errors",
                        gpu.ecc.uncorrected_aggregate,
                    ),
                ] {
                    if let Some(value) = value {
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::HardwareReported,
                                metric,
                                format!("{label}: {value}"),
                                &gpu.ecc.source,
                                Availability::Available,
                            )
                            .with_value(Some(value as f64), Some("count")),
                        );
                    }
                }
                if gpu.ecc.pending_retired_pages == Some(true) {
                    state = state.max(HealthState::Degraded);
                    component.add_limitation(
                        "GPU reports pages pending retirement".to_string(),
                    );
                }
                if gpu.ecc.uncorrected_volatile.unwrap_or(0) > 0 {
                    state = HealthState::Critical;
                } else if gpu.ecc.corrected_volatile.unwrap_or(0) > 0
                    || gpu.ecc.corrected_aggregate.unwrap_or(0) > 0
                    || gpu.ecc.uncorrected_aggregate.unwrap_or(0) > 0
                {
                    state = state.max(HealthState::Attention);
                }
                component.add_limitation(
                    "ECC aggregate counters persist across reboots; volatile counters reset on driver load"
                        .to_string(),
                );
            } else {
                component.add_missing(format!(
                    "GPU ECC counters ({:?})",
                    gpu.ecc.availability
                ));
            }
            component.with_state(state)
        })
        .collect()
}

fn memory_health(inventory: &Inventory, snapshot: &Snapshot) -> ComponentHealth {
    let mut component = ComponentHealth::new("memory", ComponentKind::Memory, "System memory");
    component.add_evidence(HealthEvidence::new(
        EvidenceNature::HardwareReported,
        "memory.modules",
        format!(
            "{} SMBIOS memory module(s)",
            inventory.memory_devices.devices.len()
        ),
        "/sys/firmware/dmi/tables",
        inventory.memory_devices.availability,
    ));
    if inventory.memory_devices.availability != Availability::Available {
        component.add_missing(format!(
            "SMBIOS memory-module details ({:?})",
            inventory.memory_devices.availability
        ));
    }
    let total = snapshot.memory.total_bytes;
    let available = snapshot.memory.available_bytes;
    let mut state = HealthState::Unknown;
    if let Some(available) = available {
        let percent = if total > 0 {
            available as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::Measured,
                "memory.available",
                format!("available memory {available} bytes ({percent:.1} %)"),
                "/proc/meminfo",
                Availability::Available,
            )
            .with_value(Some(percent), Some("%")),
        );
        state = if percent < 10.0 {
            HealthState::Attention
        } else {
            HealthState::Healthy
        };
    } else {
        component.add_missing("Available memory (MemAvailable)");
    }
    if let Some(pressure) = snapshot.memory.pressure_some_avg10 {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::Measured,
                "memory.pressure.some",
                format!("memory pressure some avg10 {pressure:.2} %"),
                "/proc/pressure/memory",
                Availability::Available,
            )
            .with_value(Some(pressure), Some("%")),
        );
        if pressure >= 10.0 {
            state = state.max(HealthState::Attention);
        }
    } else {
        component.add_missing("PSI memory pressure");
    }
    let swap_active = snapshot.memory.swap_in_bytes_per_sec.unwrap_or(0.0) > 0.0
        || snapshot.memory.swap_out_bytes_per_sec.unwrap_or(0.0) > 0.0;
    if swap_active {
        component.add_evidence(HealthEvidence::new(
            EvidenceNature::Measured,
            "memory.swap.activity",
            "swap in/out activity is non-zero",
            "/proc/vmstat",
            Availability::Available,
        ));
        state = state.max(HealthState::Attention);
    }
    for device in snapshot.memory.swap_devices.iter().take(16) {
        let percent = device.used_percent();
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::Measured,
                format!("memory.swap.device.{}", device.stable_id()),
                format!(
                    "{} {}: {} of {} bytes used",
                    device.kind.slug(),
                    crate::report::redact_path(&device.name),
                    device.used_bytes,
                    device.size_bytes
                ),
                &device.source,
                device.availability,
            )
            .with_value(percent, Some("%")),
        );
        if percent.is_some_and(|value| value >= 90.0) {
            state = state.max(HealthState::Attention);
        }
    }
    if snapshot.memory.swap_devices.is_empty() && snapshot.memory.swap_total_bytes > 0 {
        component.add_missing("Per-device swap inventory (/proc/swaps)");
    }
    if snapshot.memory.numa_nodes.is_empty() {
        component.add_missing("NUMA topology");
    } else {
        for node in snapshot.memory.numa_nodes.iter().take(8) {
            if node.distance.is_empty() {
                component.add_missing(format!("NUMA distance for node {}", node.node));
            } else {
                let maximum = node.distance.iter().copied().max().unwrap_or(0);
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::HardwareReported,
                        "memory.numa.distance",
                        format!(
                            "NUMA node {} maximum reported distance {}",
                            node.node, maximum
                        ),
                        "/sys/devices/system/node",
                        Availability::Available,
                    )
                    .with_value(Some(maximum as f64), None),
                );
            }
            if let Some(cpulist) = &node.cpulist {
                component.add_evidence(HealthEvidence::new(
                    EvidenceNature::HardwareReported,
                    "memory.numa.cpulist",
                    format!("NUMA node {} CPUs {}", node.node, cpulist),
                    "/sys/devices/system/node",
                    Availability::Available,
                ));
            }
        }
        component.add_limitation(
            "NUMA distances are relative kernel topology values, not latency measurements"
                .to_string(),
        );
    }
    if snapshot.memory.edac.is_empty() {
        component.add_missing("ECC capability and error counters (EDAC not exposed)");
    } else {
        for edac in snapshot.memory.edac.iter().take(32) {
            let corrected = edac.corrected_errors.unwrap_or(0);
            let uncorrected = edac.uncorrected_errors.unwrap_or(0);
            let text = format!(
                "{} corrected {corrected}, uncorrected {uncorrected}",
                edac.identifier()
            );
            component.add_evidence(
                HealthEvidence::new(
                    EvidenceNature::HardwareReported,
                    "memory.ecc.errors",
                    text,
                    edac.source.clone(),
                    edac.availability,
                )
                .with_value(Some(uncorrected as f64), Some("count")),
            );
            if uncorrected > 0 {
                state = HealthState::Critical;
            } else if corrected > 0 {
                state = state.max(HealthState::Attention);
            }
            if edac.availability == Availability::PermissionRestricted {
                state = state.max(HealthState::Unknown);
                component.add_missing("EDAC counters are permission-restricted");
            }
        }
        component.add_limitation(
            "EDAC controller and DIMM rows overlap and are never summed into a total".to_string(),
        );
    }
    component
        .add_limitation("Physical memory utilization is distinct from cache and available memory");
    component.with_state(state)
}

fn storage_health(snapshot: &Snapshot, smart: &HashMap<String, SmartData>) -> Vec<ComponentHealth> {
    if smart.is_empty() {
        let mut component = ComponentHealth::new("storage", ComponentKind::Storage, "Storage");
        component.add_missing("SMART/NVMe health has not been sampled");
        component.add_limitation("Storage health requires an explicit read-only query".to_string());
        return vec![component.with_state(HealthState::Unknown)];
    }
    let mut components: Vec<ComponentHealth> = smart
        .values()
        .map(|data| {
            let mut component = ComponentHealth::new(
                format!("storage-{}", data.device),
                ComponentKind::Storage,
                data.device.clone(),
            );
            let state = match data.availability {
                Availability::Available => {
                    let mut state = HealthState::Healthy;
                    if data.health_passed == Some(false) {
                        state = HealthState::Critical;
                        component.add_evidence(HealthEvidence::new(
                            EvidenceNature::HardwareReported,
                            "storage.health",
                            "device-reported SMART health check failed",
                            &data.source,
                            Availability::Available,
                        ));
                    }
                    if data.critical_warning.unwrap_or(0) > 0 {
                        state = HealthState::Critical;
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::HardwareReported,
                                "storage.critical_warning",
                                "NVMe critical warning is non-zero",
                                &data.source,
                                Availability::Available,
                            )
                            .with_value(data.critical_warning.map(|value| value as f64), None),
                        );
                    }
                    if data.media_errors.unwrap_or(0) > 0 {
                        state = state.max(HealthState::Attention);
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::HardwareReported,
                                "storage.media_errors",
                                "media errors reported",
                                &data.source,
                                Availability::Available,
                            )
                            .with_value(data.media_errors.map(|value| value as f64), None),
                        );
                    }
                    if data.uncorrectable_sectors.unwrap_or(0) > 0
                        || data.pending_sectors.unwrap_or(0) > 0
                        || data.reallocated_sectors.unwrap_or(0) > 0
                    {
                        state = state.max(HealthState::Attention);
                        component.add_evidence(HealthEvidence::new(
                            EvidenceNature::HardwareReported,
                            "storage.sector_indicators",
                            "pending, uncorrectable or reallocated sectors reported",
                            &data.source,
                            Availability::Available,
                        ));
                    }
                    if let (Some(spare), Some(threshold)) = (
                        data.available_spare_percent,
                        data.available_spare_threshold_percent,
                    ) && spare <= threshold
                    {
                        state = state.max(HealthState::Attention);
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::HardwareReported,
                                "storage.available_spare",
                                "available spare is at or below the threshold",
                                &data.source,
                                Availability::Available,
                            )
                            .with_value(Some(spare), Some("%")),
                        );
                    }
                    if data.percentage_used.unwrap_or(0.0) >= 90.0 {
                        state = state.max(HealthState::Attention);
                    }
                    if let Some(temperature) = data.temperature_c {
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::Measured,
                                "storage.temperature",
                                format!("drive temperature {temperature:.1} C"),
                                &data.source,
                                Availability::Available,
                            )
                            .with_value(Some(temperature), Some("C")),
                        );
                        if temperature >= 70.0 {
                            state = state.max(HealthState::Attention);
                        }
                    }
                    if let Some(power_on) = data.power_on_hours {
                        component.add_evidence(
                            HealthEvidence::new(
                                EvidenceNature::HardwareReported,
                                "storage.power_on_hours",
                                format!("power-on hours {power_on}"),
                                &data.source,
                                Availability::Available,
                            )
                            .with_value(Some(power_on as f64), Some("h")),
                        );
                    }
                    state
                }
                Availability::PermissionRestricted => {
                    component
                        .add_missing("SMART requires permission HardwareScope does not request");
                    HealthState::Unknown
                }
                Availability::Unsupported | Availability::NotSampled => {
                    component.add_missing("Device does not expose supported SMART data");
                    HealthState::Unsupported
                }
                Availability::Stale => HealthState::Unknown,
                Availability::TemporarilyUnavailable
                | Availability::DeviceDisconnected
                | Availability::InvalidReading
                | Availability::Disabled => HealthState::Unknown,
            };
            component
                .add_limitation("Vendor-specific SMART attributes are not universally interpreted");
            component.with_state(state)
        })
        .collect();
    for disk in &snapshot.disks {
        if let Some(component) = components
            .iter_mut()
            .find(|component| component.id == format!("storage-{}", disk.name))
        {
            if let Some(latency) = disk.average_latency_ms {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Derived,
                        "storage.latency",
                        format!("average request latency {latency:.2} ms"),
                        "/proc/diskstats",
                        Availability::Available,
                    )
                    .with_value(Some(latency), Some("ms")),
                );
            }
            if let Some(utilization) = disk.utilization_percent {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Derived,
                        "storage.utilization",
                        format!("device utilization {utilization:.1} %"),
                        "/proc/diskstats",
                        Availability::Available,
                    )
                    .with_value(Some(utilization), Some("%")),
                );
            }
        }
    }
    components
}

fn filesystem_health(inventory: &Inventory) -> Vec<ComponentHealth> {
    let filesystems = crate::filesystem_state::filesystem_snapshots(&inventory.disks);
    if filesystems.is_empty() {
        let mut component =
            ComponentHealth::new("filesystem", ComponentKind::Storage, "Filesystems");
        component.add_missing("Filesystem capacity inventory");
        return vec![component.with_state(HealthState::Unsupported)];
    }
    filesystems
        .into_iter()
        .take(64)
        .map(|filesystem| {
            let mut component = ComponentHealth::new(
                stable_id(
                    "filesystem",
                    &[
                        &filesystem.mount_point,
                        filesystem.filesystem_type.as_deref().unwrap_or("unknown"),
                    ],
                ),
                ComponentKind::Storage,
                format!(
                    "{} {}",
                    filesystem
                        .filesystem_type
                        .as_deref()
                        .unwrap_or("filesystem"),
                    filesystem.display_mount()
                ),
            );
            let state = match filesystem.state {
                crate::filesystem_state::FilesystemState::Healthy => HealthState::Healthy,
                crate::filesystem_state::FilesystemState::Attention => HealthState::Attention,
                crate::filesystem_state::FilesystemState::Degraded => HealthState::Degraded,
                crate::filesystem_state::FilesystemState::Critical => HealthState::Critical,
                crate::filesystem_state::FilesystemState::Unknown => HealthState::Unknown,
            };
            if let Some(percent) = filesystem.used_percent {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Derived,
                        "filesystem.used_percent",
                        format!("{} {percent:.1} % used", filesystem.display_mount()),
                        "statvfs",
                        Availability::Available,
                    )
                    .with_value(Some(percent), Some("%")),
                );
            } else {
                component.add_missing("Filesystem total/available capacity");
            }
            if let Some(percent) = filesystem.inode_used_percent {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Derived,
                        "filesystem.inode_used_percent",
                        format!("{} {percent:.1} % inodes used", filesystem.display_mount()),
                        "statvfs",
                        Availability::Available,
                    )
                    .with_value(Some(percent), Some("%")),
                );
            } else {
                component.add_missing("Filesystem inode capacity");
            }
            if let Some(total) = filesystem.total_bytes {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "filesystem.total_bytes",
                        format!("{} total {total} bytes", filesystem.display_mount()),
                        "statvfs",
                        Availability::Available,
                    )
                    .with_value(Some(total as f64), Some("B")),
                );
            }
            if let Some(available) = filesystem.available_bytes {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "filesystem.available_bytes",
                        format!("{} available {available} bytes", filesystem.display_mount()),
                        "statvfs",
                        Availability::Available,
                    )
                    .with_value(Some(available as f64), Some("B")),
                );
            }
            component.add_evidence(HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "filesystem.type",
                filesystem
                    .filesystem_type
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
                "mountinfo",
                Availability::Available,
            ));
            component.add_limitation(
                "Capacity thresholds (80/90/97 %) are screening heuristics, not hardware limits"
                    .to_string(),
            );
            component.with_state(state)
        })
        .collect()
}

fn battery_health(snapshot: &Snapshot) -> Vec<ComponentHealth> {
    snapshot
        .batteries
        .iter()
        .map(|battery| {
            let mut component = ComponentHealth::new(
                format!("battery-{}", battery.name),
                ComponentKind::Battery,
                battery.name.clone(),
            );
            let mut state = HealthState::Unknown;
            if let Some(health) = battery.health_percent_estimate {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Estimated,
                        "battery.health",
                        format!("estimated full-charge/design capacity {health:.1} %"),
                        "power_supply",
                        Availability::Available,
                    )
                    .with_value(Some(health), Some("%")),
                );
                state = if health < 80.0 {
                    HealthState::Attention
                } else {
                    HealthState::Healthy
                };
                component.add_limitation(
                    "Battery health is an estimate from reported capacities, not a guarantee"
                        .to_string(),
                );
            } else {
                component.add_missing("Compatible design and full-charge capacity");
            }
            if let Some(chemistry) = &battery.chemistry {
                component.add_evidence(HealthEvidence::new(
                    EvidenceNature::HardwareReported,
                    "battery.chemistry",
                    chemistry.clone(),
                    "power_supply",
                    Availability::Available,
                ));
            }
            if let Some(cycles) = battery.cycle_count {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::HardwareReported,
                        "battery.cycles",
                        format!("{cycles} charge cycles"),
                        "power_supply",
                        Availability::Available,
                    )
                    .with_value(Some(cycles as f64), None),
                );
            }
            if let Some(power) = battery.power_w {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Measured,
                        "battery.power",
                        format!("battery power {power:.2} W"),
                        "power_supply",
                        Availability::Available,
                    )
                    .with_value(Some(power), Some("W")),
                );
            }
            component.add_evidence(HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "battery.status",
                battery.status.clone(),
                "power_supply",
                Availability::Available,
            ));
            if let Some(ac) = battery.ac_online {
                component.add_evidence(HealthEvidence::new(
                    EvidenceNature::HardwareReported,
                    "battery.ac_online",
                    format!("AC online: {ac}"),
                    "power_supply",
                    Availability::Available,
                ));
            }
            if let Some(remaining) = battery.time_remaining_s {
                component.add_evidence(
                    HealthEvidence::new(
                        EvidenceNature::Estimated,
                        "battery.time_remaining",
                        format!("estimated remaining {remaining:.0} s"),
                        "power_supply",
                        Availability::Available,
                    )
                    .with_value(Some(remaining), Some("s")),
                );
            }
            component.with_state(state)
        })
        .collect()
}

fn network_health(inventory: &Inventory, snapshot: &Snapshot) -> ComponentHealth {
    let mut component =
        ComponentHealth::new("network", ComponentKind::Network, "Network interfaces");
    let errors: u64 = snapshot
        .networks
        .iter()
        .map(|interface| {
            interface.rx_errors.unwrap_or(0)
                + interface.tx_errors.unwrap_or(0)
                + interface.rx_dropped.unwrap_or(0)
                + interface.tx_dropped.unwrap_or(0)
        })
        .sum();
    let up = inventory
        .network
        .iter()
        .filter(|interface| interface.operational_state.as_deref() == Some("up"))
        .count();
    let down = inventory
        .network
        .iter()
        .filter(|interface| interface.operational_state.as_deref() == Some("down"))
        .count();
    let virtual_count = inventory
        .network
        .iter()
        .filter(|interface| interface.virtual_interface)
        .count();
    if snapshot.networks.is_empty() && inventory.network.is_empty() {
        component.add_missing("Network interface inventory");
        return component.with_state(HealthState::Unsupported);
    }
    component.add_evidence(
        HealthEvidence::new(
            EvidenceNature::HardwareReported,
            "network.interface.inventory",
            format!(
                "{} interfaces: {up} up, {down} down, {} virtual",
                inventory.network.len(),
                virtual_count
            ),
            "/sys/class/net",
            Availability::Available,
        )
        .with_value(Some(inventory.network.len() as f64), Some("count")),
    );
    component.add_evidence(
        HealthEvidence::new(
            EvidenceNature::Measured,
            "network.error_counters",
            format!("aggregate error/drop counters {errors}"),
            "/proc/net/dev",
            Availability::Available,
        )
        .with_value(Some(errors as f64), Some("count")),
    );
    let mut state = if errors > 0 || down > 0 {
        HealthState::Attention
    } else if up == 0 && !inventory.network.is_empty() {
        HealthState::Unknown
    } else {
        HealthState::Healthy
    };
    let maximum_utilization = snapshot
        .networks
        .iter()
        .filter_map(|network| network.utilization_percent())
        .reduce(f64::max);
    if let Some(utilization) = maximum_utilization {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::Derived,
                "network.utilization",
                format!("maximum interface utilization {utilization:.1} %"),
                "/sys/class/net/*/speed",
                Availability::Available,
            )
            .with_value(Some(utilization), Some("%")),
        );
        if utilization >= 90.0 {
            state = state.max(HealthState::Attention);
            component.add_limitation(
                "High interface utilization is a capacity indicator, not a fault".to_string(),
            );
        }
    } else {
        component.add_missing("Negotiated link speed for interface utilization");
    }
    component.with_state(state)
}

fn usb_health(inventory: &Inventory) -> ComponentHealth {
    let mut component = ComponentHealth::new("usb", ComponentKind::Usb, "USB devices");
    if inventory.usb_devices.is_empty() {
        component.add_missing("USB device inventory");
        return component.with_state(HealthState::Unsupported);
    }
    let hubs = inventory
        .usb_devices
        .iter()
        .filter(|device| device.is_hub)
        .count();
    let with_speed = inventory
        .usb_devices
        .iter()
        .filter(|device| device.speed_mbps.is_some())
        .count();
    let with_driver = inventory
        .usb_devices
        .iter()
        .filter(|device| device.driver.is_some())
        .count();
    component.add_evidence(HealthEvidence::new(
        EvidenceNature::HardwareReported,
        "usb.device.inventory",
        format!(
            "{} USB device(s), {hubs} hub(s), {with_speed} with negotiated speed, {with_driver} with a driver",
            inventory.usb_devices.len()
        ),
        "/sys/bus/usb/devices",
        Availability::Available,
    ));
    if with_speed < inventory.usb_devices.len() {
        component.add_missing("Negotiated USB speed for some devices");
    }
    if with_driver < inventory.usb_devices.len() {
        component.add_missing("Kernel driver for some USB devices");
    }
    component.with_state(if with_speed == 0 {
        HealthState::Unknown
    } else {
        HealthState::Healthy
    })
}

fn pcie_health(inventory: &Inventory) -> ComponentHealth {
    let mut component = ComponentHealth::new("pcie", ComponentKind::Pcie, "PCIe error reporting");
    let mut state = HealthState::Healthy;
    let degraded = crate::pcie_link::degraded_link_count(&inventory.pci_devices);
    if degraded > 0 {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "pcie.link.degraded",
                format!("{degraded} PCIe function(s) below reported maximum link"),
                "/sys/bus/pci/devices/*/current_link_*",
                Availability::Available,
            )
            .with_value(Some(degraded as f64), Some("count")),
        );
        component.add_limitation(
            "A narrower or slower link may be active power management, not a fault".to_string(),
        );
        state = HealthState::Attention;
    }
    let available: Vec<_> = inventory
        .pci_devices
        .iter()
        .filter(|device| device.aer.availability == Availability::Available)
        .collect();
    let restricted = inventory
        .pci_devices
        .iter()
        .filter(|device| device.aer.availability == Availability::PermissionRestricted)
        .count();
    if available.is_empty() {
        component.add_missing(if restricted > 0 {
            "PCIe AER counters are permission-restricted"
        } else {
            "PCIe AER counters are not exposed"
        });
        return component.with_state(state.max(if restricted > 0 {
            HealthState::Unknown
        } else {
            HealthState::Unsupported
        }));
    }
    let correctable: u64 = available
        .iter()
        .map(|device| device.aer.correctable_total())
        .sum();
    let nonfatal: u64 = available
        .iter()
        .map(|device| device.aer.nonfatal_total())
        .sum();
    let fatal: u64 = available
        .iter()
        .map(|device| device.aer.fatal_total())
        .sum();
    component.add_evidence(
        HealthEvidence::new(
            EvidenceNature::HardwareReported,
            "pcie.aer.totals",
            format!(
                "{} device(s): correctable {correctable}, nonfatal {nonfatal}, fatal {fatal}",
                available.len()
            ),
            "/sys/bus/pci/devices/*/aer_dev_*",
            Availability::Available,
        )
        .with_value(Some(fatal as f64), Some("count")),
    );
    for device in available
        .iter()
        .filter(|device| device.aer.has_errors())
        .take(16)
    {
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                "pcie.aer.device",
                format!(
                    "{}: correctable {}, nonfatal {}, fatal {}",
                    device.address,
                    device.aer.correctable_total(),
                    device.aer.nonfatal_total(),
                    device.aer.fatal_total()
                ),
                format!("/sys/bus/pci/devices/{}/aer_dev_*", device.address),
                Availability::Available,
            )
            .with_value(Some(device.aer.fatal_total() as f64), Some("count")),
        );
    }
    component.add_limitation(
        "AER counters are cumulative hardware-reported errors; they do not prove a current fault"
            .to_string(),
    );
    component.with_state(if correctable > 0 || nonfatal > 0 || fatal > 0 {
        state.max(HealthState::Attention)
    } else {
        state
    })
}

fn sensor_health(snapshot: &Snapshot) -> ComponentHealth {
    let mut component =
        ComponentHealth::new("sensors", ComponentKind::Sensors, "Sensor availability");
    let total = snapshot.sensors.len();
    let available = snapshot
        .sensors
        .iter()
        .filter(|sensor| sensor.availability == Availability::Available)
        .count();
    let permission = snapshot
        .sensors
        .iter()
        .filter(|sensor| sensor.availability == Availability::PermissionRestricted)
        .count();
    component.add_evidence(HealthEvidence::new(
        EvidenceNature::Measured,
        "sensors.available",
        format!("{available}/{total} sensors available"),
        "hwmon",
        Availability::Available,
    ));
    for limit in snapshot.sensor_limits.iter().take(32) {
        let text = match limit.value {
            Some(value) => format!("{} {} limit {value:.1} C", limit.label, limit.kind.slug()),
            None => format!("{} {} limit unavailable", limit.label, limit.kind.slug()),
        };
        component.add_evidence(
            HealthEvidence::new(
                EvidenceNature::HardwareReported,
                format!("sensor.limit.{}", limit.kind.slug()),
                text,
                limit.source.clone(),
                limit.availability,
            )
            .with_value(limit.value, Some("C")),
        );
    }
    let state = if total == 0 {
        HealthState::Unsupported
    } else if permission > 0 {
        HealthState::Unknown
    } else if available == total {
        HealthState::Healthy
    } else if available == 0 {
        HealthState::Unsupported
    } else {
        HealthState::Attention
    };
    if permission > 0 {
        component.add_missing("Some sensors require permission HardwareScope does not request");
    }
    component.with_state(state)
}

fn collector_health(snapshot: &Snapshot) -> Vec<ComponentHealth> {
    snapshot
        .errors
        .iter()
        .map(|error| {
            let mut component = ComponentHealth::new(
                format!("collector-{}", error.collector),
                ComponentKind::Collector,
                error.collector.clone(),
            );
            component.add_evidence(HealthEvidence::new(
                EvidenceNature::Unavailable,
                "collector.error",
                error.message.clone(),
                &error.collector,
                Availability::TemporarilyUnavailable,
            ));
            component.with_state(HealthState::Unknown)
        })
        .collect()
}

fn stable_id(prefix: &str, parts: &[&str]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{prefix}:{hash:016x}")
}

fn frequency_pair(min: Option<f64>, max: Option<f64>) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!("{min:.0} .. {max:.0} Hz"),
        (Some(min), None) => format!("min {min:.0} Hz"),
        (None, Some(max)) => format!("max {max:.0} Hz"),
        (None, None) => "unavailable".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::devices::SmartAttribute;
    use crate::model::snapshot::{
        BatterySample, CpuInfo, CpuSample, DiskInfo, DiskKind, FilesystemInfo, GpuSample,
        MemoryErrorSample, MemorySample, NetworkSample, SensorReading,
    };

    fn smart(health: Option<bool>, media_errors: Option<u64>) -> SmartData {
        SmartData {
            device: "nvme0".to_string(),
            queried_at_ms: 1_000,
            availability: Availability::Available,
            source: "fixture".to_string(),
            health_passed: health,
            media_errors,
            attributes: vec![SmartAttribute {
                id: 194,
                name: "Temperature_Celsius".to_string(),
                raw: Some("40".to_string()),
                ..SmartAttribute::default()
            }],
            ..SmartData::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            sampled_at_ms: 1_000,
            cpu: CpuSample {
                total_usage_percent: Some(25.0),
                ..CpuSample::default()
            },
            memory: MemorySample {
                total_bytes: 100,
                available_bytes: Some(80),
                pressure_some_avg10: Some(1.0),
                ..MemorySample::default()
            },
            sensors: vec![SensorReading {
                id: "coretemp:Package".to_string(),
                chip: "coretemp".to_string(),
                device: None,
                label: "Package".to_string(),
                category: SensorCategory::Temperature,
                unit: crate::model::Unit::Celsius,
                availability: Availability::Available,
                value: Some(55.0),
                source: "fixture".to_string(),
                timestamp_ms: 1_000,
            }],
            ..Snapshot::default()
        }
    }

    #[test]
    fn profile_has_no_composite_score_and_keeps_evidence() {
        let profile = inspect(
            &Inventory::default(),
            &snapshot(),
            &HashMap::from([("nvme0".to_string(), smart(Some(true), Some(0)))]),
            None,
        );
        assert!(profile.component("cpu").is_some());
        assert!(profile.component("memory").is_some());
        assert!(
            profile
                .component("cpu")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "cpu.temperature.max")
        );
        assert!(profile.overall_state() <= HealthState::Attention);
    }

    #[test]
    fn device_reported_failure_is_critical() {
        let profile = inspect(
            &Inventory::default(),
            &snapshot(),
            &HashMap::from([("nvme0".to_string(), smart(Some(false), Some(2)))]),
            None,
        );
        let storage = profile.component("storage-nvme0").unwrap();
        assert_eq!(storage.state, HealthState::Critical);
        assert!(storage.evidence.iter().any(|evidence| {
            evidence.nature == EvidenceNature::HardwareReported
                && evidence.metric == "storage.health"
        }));
    }

    #[test]
    fn permission_restricted_smart_is_unknown_not_healthy() {
        let mut data = smart(None, None);
        data.availability = Availability::PermissionRestricted;
        let profile = inspect(
            &Inventory::default(),
            &snapshot(),
            &HashMap::from([("nvme0".to_string(), data)]),
            None,
        );
        assert_eq!(
            profile.component("storage-nvme0").unwrap().state,
            HealthState::Unknown
        );
        assert!(
            profile
                .component("storage-nvme0")
                .unwrap()
                .missing
                .iter()
                .any(|item| item.contains("permission"))
        );
    }

    #[test]
    fn missing_metrics_are_explicit() {
        let profile = inspect(
            &Inventory::default(),
            &Snapshot::default(),
            &HashMap::new(),
            None,
        );
        assert!(
            profile
                .component("cpu")
                .unwrap()
                .missing
                .iter()
                .any(|item| item.contains("temperature"))
        );
        assert!(
            profile
                .component("memory")
                .unwrap()
                .missing
                .iter()
                .any(|item| item.contains("ECC"))
        );
        assert_eq!(
            profile.component("storage").unwrap().state,
            HealthState::Unknown
        );
    }

    #[test]
    fn memory_pressure_and_swap_raise_attention() {
        let snapshot = Snapshot {
            memory: MemorySample {
                total_bytes: 100,
                available_bytes: Some(80),
                pressure_some_avg10: Some(25.0),
                swap_out_bytes_per_sec: Some(10.0),
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        assert_eq!(
            profile.component("memory").unwrap().state,
            HealthState::Attention
        );
    }

    #[test]
    fn edac_uncorrected_errors_are_critical_memory_evidence() {
        let snapshot = Snapshot {
            memory: MemorySample {
                edac: vec![MemoryErrorSample {
                    controller: "mc0".to_string(),
                    dimm: Some("dimm0".to_string()),
                    label: Some("DIMM_A1".to_string()),
                    location: Some("ChannelA-DIMM0".to_string()),
                    memory_type: Some("DDR4".to_string()),
                    corrected_errors: Some(2),
                    uncorrected_errors: Some(1),
                    availability: Availability::Available,
                    source: "fixture".to_string(),
                }],
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        let memory = profile.component("memory").unwrap();
        assert_eq!(memory.state, HealthState::Critical);
        assert!(
            memory
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "memory.ecc.errors")
        );
    }

    #[test]
    fn cpu_frequency_capabilities_become_distinct_evidence() {
        let inventory = Inventory {
            cpu: CpuInfo {
                energy_performance_preference: Some("balance_power".to_string()),
                hardware_min_frequency_hz: Some(800_000_000.0),
                hardware_max_frequency_hz: Some(5_000_000_000.0),
                scaling_min_frequency_hz: Some(1_200_000_000.0),
                scaling_max_frequency_hz: Some(4_000_000_000.0),
                base_frequency_hz: Some(3_000_000_000.0),
                available_frequencies_hz: vec![4_000_000_000.0, 3_000_000_000.0],
                ..CpuInfo::default()
            },
            ..Inventory::default()
        };
        let profile = inspect(&inventory, &snapshot(), &HashMap::new(), None);
        let cpu = profile.component("cpu").unwrap();
        for metric in [
            "cpu.energy_performance_preference",
            "cpu.frequency.hardware_limit",
            "cpu.frequency.scaling_limit",
            "cpu.frequency.base",
            "cpu.frequency.available_steps",
        ] {
            assert!(
                cpu.evidence
                    .iter()
                    .any(|evidence| evidence.metric == metric),
                "missing {metric}"
            );
        }
    }

    #[test]
    fn numa_distance_and_cpu_lists_are_evidence() {
        let snapshot = Snapshot {
            memory: MemorySample {
                numa_nodes: vec![crate::model::snapshot::NumaMemory {
                    node: 0,
                    total_bytes: 100,
                    free_bytes: 50,
                    distance: vec![10, 21],
                    cpulist: Some("0-3".to_string()),
                }],
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        let memory = profile.component("memory").unwrap();
        assert!(
            memory
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "memory.numa.distance")
        );
        assert!(
            memory
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "memory.numa.cpulist")
        );
    }

    #[test]
    fn cooling_device_state_is_evidence_not_a_fan_control_claim() {
        let snapshot = Snapshot {
            cooling_devices: vec![crate::model::snapshot::CoolingDeviceSample {
                name: "cooling_device0".to_string(),
                kind: "Processor".to_string(),
                max_state: Some(10),
                current_state: Some(3),
                availability: Availability::Available,
                source: "fixture".to_string(),
            }],
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        assert!(
            profile
                .component("cpu")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| {
                    evidence.metric == "thermal.cooling" && evidence.value == Some(30.0)
                })
        );
    }

    #[test]
    fn memory_module_inventory_is_evidence_without_a_health_score() {
        let inventory = Inventory {
            memory_devices: crate::model::devices::DmiMemoryInventory {
                devices: vec![crate::model::devices::MemoryDevice {
                    slot: Some("DIMM0".to_string()),
                    bank_locator: Some("BANK0".to_string()),
                    part_number: Some("FIXTURE-PART".to_string()),
                    availability: Availability::Available,
                    ..crate::model::devices::MemoryDevice::default()
                }],
                availability: Availability::Available,
            },
            ..Inventory::default()
        };
        let profile = inspect(&inventory, &Snapshot::default(), &HashMap::new(), None);
        let memory = profile.component("memory").unwrap();
        assert!(
            memory
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "memory.modules")
        );
    }

    #[test]
    fn per_device_swap_usage_is_evidence_and_can_raise_attention() {
        let snapshot = Snapshot {
            memory: MemorySample {
                swap_total_bytes: 100,
                swap_devices: vec![crate::model::snapshot::SwapDeviceSample {
                    name: "/swapfile".to_string(),
                    kind: crate::model::snapshot::SwapKind::File,
                    size_bytes: 100,
                    used_bytes: 95,
                    priority: 0,
                    availability: Availability::Available,
                    source: "/proc/swaps".to_string(),
                }],
                ..MemorySample::default()
            },
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        let memory = profile.component("memory").unwrap();
        assert_eq!(memory.state, HealthState::Attention);
        assert!(
            memory
                .evidence
                .iter()
                .any(|evidence| evidence.metric.starts_with("memory.swap.device."))
        );
    }

    #[test]
    fn gpu_and_battery_states_use_available_evidence() {
        let snapshot = Snapshot {
            gpu_fresh: true,
            gpus: vec![GpuSample {
                id: "gpu0".to_string(),
                temperature_c: Some(90.0),
                engine_utilization: crate::model::snapshot::GpuEngineUtilization::from_values(
                    Some(10),
                    Some(20),
                    "fixture",
                ),
                throttle: crate::model::snapshot::GpuThrottleState::from_reported(
                    vec![crate::model::snapshot::GpuThrottleReason::SoftwareThermal],
                    0,
                    true,
                    "fixture",
                ),
                power_limits: crate::model::snapshot::GpuPowerLimits {
                    configured_watts: Some(180.0),
                    enforced_watts: Some(200.0),
                    availability: Availability::Available,
                    source: "fixture".to_string(),
                    ..crate::model::snapshot::GpuPowerLimits::default()
                },
                thermal_limits: crate::model::snapshot::GpuThermalLimits {
                    slowdown_c: Some(85.0),
                    shutdown_c: Some(100.0),
                    availability: Availability::Available,
                    source: "fixture".to_string(),
                    ..crate::model::snapshot::GpuThermalLimits::default()
                },
                source: "fixture".to_string(),
                ..GpuSample::default()
            }],
            batteries: vec![BatterySample {
                name: "BAT0".to_string(),
                status: "Discharging".to_string(),
                chemistry: Some("Li-ion".to_string()),
                health_percent_estimate: Some(70.0),
                capacity_percent: Some(80.0),
                ac_online: Some(false),
                ..BatterySample::default()
            }],
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        assert_eq!(
            profile.component("gpu-gpu0").unwrap().state,
            HealthState::Attention
        );
        assert!(
            profile
                .component("gpu-gpu0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "gpu.encoder.utilization")
        );
        assert!(
            profile
                .component("gpu-gpu0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "gpu.throttle.software_thermal")
        );
        assert!(
            profile
                .component("gpu-gpu0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "gpu.power.limit")
        );
        assert!(
            profile
                .component("gpu-gpu0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "gpu.thermal.limit")
        );
        assert_eq!(
            profile.component("battery-BAT0").unwrap().state,
            HealthState::Attention
        );
        assert!(
            profile
                .component("battery-BAT0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "battery.chemistry")
        );
        assert!(
            profile
                .component("battery-BAT0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "battery.status")
        );
        assert!(
            profile
                .component("battery-BAT0")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "battery.ac_online")
        );
    }

    #[test]
    fn stale_gpu_is_unknown_not_a_fresh_reading() {
        let snapshot = Snapshot {
            gpu_fresh: false,
            gpus: vec![GpuSample {
                id: "gpu0".to_string(),
                temperature_c: Some(40.0),
                ..GpuSample::default()
            }],
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        assert_eq!(
            profile.component("gpu-gpu0").unwrap().state,
            HealthState::Unknown
        );
    }

    #[test]
    fn network_errors_raise_attention() {
        let snapshot = Snapshot {
            networks: vec![NetworkSample {
                name: "eth0".to_string(),
                rx_errors: Some(2),
                ..NetworkSample::default()
            }],
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        assert_eq!(
            profile.component("network").unwrap().state,
            HealthState::Attention
        );
    }

    #[test]
    fn network_link_down_is_attention_with_interface_evidence() {
        let inventory = Inventory {
            network: vec![crate::model::snapshot::NetInfo {
                name: "eth0".to_string(),
                kind: "ethernet".to_string(),
                virtual_interface: false,
                operational_state: Some("down".to_string()),
                speed_mbps: Some(1000),
                mtu: Some(1500),
            }],
            ..Inventory::default()
        };
        let profile = inspect(&inventory, &Snapshot::default(), &HashMap::new(), None);
        let network = profile.component("network").unwrap();
        assert_eq!(network.state, HealthState::Attention);
        assert!(
            network
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "network.interface.inventory")
        );
    }

    #[test]
    fn usb_health_is_explicit_about_inventory_and_missing_speed() {
        let inventory = Inventory {
            usb_devices: vec![crate::model::devices::UsbDevice {
                topology: "1-1".to_string(),
                speed_mbps: Some(480.0),
                driver: Some("usbhid".to_string()),
                ..crate::model::devices::UsbDevice::default()
            }],
            ..Inventory::default()
        };
        let profile = inspect(&inventory, &Snapshot::default(), &HashMap::new(), None);
        assert_eq!(
            profile.component("usb").unwrap().state,
            HealthState::Healthy
        );
        assert!(
            profile
                .component("usb")
                .unwrap()
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "usb.device.inventory")
        );

        let empty = inspect(
            &Inventory::default(),
            &Snapshot::default(),
            &HashMap::new(),
            None,
        );
        assert_eq!(
            empty.component("usb").unwrap().state,
            HealthState::Unsupported
        );
    }

    #[test]
    fn filesystem_capacity_is_reported_without_composite_score() {
        let inventory = Inventory {
            disks: vec![DiskInfo {
                name: "nvme0n1p2".to_string(),
                kind: DiskKind::Partition,
                model: None,
                vendor: None,
                firmware: None,
                size_bytes: None,
                transport: None,
                logical_block_size: None,
                physical_block_size: None,
                rotational: None,
                read_only: None,
                removable: None,
                mount_points: vec!["/".to_string()],
                filesystems: vec![FilesystemInfo {
                    mount_point: "/".to_string(),
                    fs_type: Some("ext4".to_string()),
                    total_bytes: Some(100),
                    available_bytes: Some(2),
                    inodes_total: Some(100),
                    inodes_free: Some(50),
                }],
            }],
            ..Inventory::default()
        };
        let profile = inspect(&inventory, &Snapshot::default(), &HashMap::new(), None);
        let filesystem = profile
            .components
            .iter()
            .find(|component| component.label.starts_with("ext4"))
            .expect("filesystem health");
        assert_eq!(filesystem.state, HealthState::Critical);
        assert!(
            filesystem
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "filesystem.used_percent")
        );

        let empty = inspect(
            &Inventory::default(),
            &Snapshot::default(),
            &HashMap::new(),
            None,
        );
        assert!(
            empty
                .components
                .iter()
                .any(|component| component.id == "filesystem"
                    && component.state == HealthState::Unsupported)
        );
    }

    #[test]
    fn high_network_utilization_is_attention_with_a_limitation() {
        let snapshot = Snapshot {
            networks: vec![NetworkSample {
                name: "eth0".to_string(),
                speed_mbps: Some(1000),
                rx_bytes_per_sec: Some(125_000_000.0),
                tx_bytes_per_sec: Some(0.0),
                ..NetworkSample::default()
            }],
            ..Snapshot::default()
        };
        let profile = inspect(&Inventory::default(), &snapshot, &HashMap::new(), None);
        let network = profile.component("network").unwrap();
        assert_eq!(network.state, HealthState::Attention);
        assert!(
            network
                .evidence
                .iter()
                .any(|evidence| evidence.metric == "network.utilization")
        );
        assert!(
            network
                .limitations
                .iter()
                .any(|limitation| limitation.contains("capacity indicator"))
        );
    }

    #[test]
    fn pcie_aer_errors_are_attention_not_a_prediction() {
        let inventory = Inventory {
            pci_devices: vec![crate::model::devices::PciDevice {
                address: "0000:01:00.0".to_string(),
                current_link_width: Some(1),
                max_link_width: Some(16),
                aer: crate::model::devices::PciAerCounters {
                    correctable: [("RxErr".to_string(), 2)].into_iter().collect(),
                    availability: Availability::Available,
                    ..crate::model::devices::PciAerCounters::default()
                },
                ..crate::model::devices::PciDevice::default()
            }],
            ..Inventory::default()
        };
        let profile = inspect(&inventory, &Snapshot::default(), &HashMap::new(), None);
        let pcie = profile.component("pcie").unwrap();
        assert_eq!(pcie.state, HealthState::Attention);
        assert!(
            pcie.evidence
                .iter()
                .any(|evidence| evidence.metric == "pcie.aer.device")
        );
        assert!(
            pcie.limitations
                .iter()
                .any(|limitation| limitation.contains("cumulative"))
        );
        assert!(
            pcie.evidence
                .iter()
                .any(|evidence| evidence.metric == "pcie.link.degraded")
        );
    }

    #[test]
    fn profile_comparison_is_conservative_about_changes() {
        let first = inspect(&Inventory::default(), &snapshot(), &HashMap::new(), None);
        let mut second = first.clone();
        second.id = "health:second".to_string();
        second.created_at_ms = 2_000;
        if let Some(cpu) = second.components.iter_mut().find(|item| item.id == "cpu") {
            cpu.state = HealthState::Attention;
        }
        let delta = compare_profiles(&first, &second);
        assert!(delta.components.iter().any(|component| {
            component.id == "cpu" && component.change == HealthChange::Worsened
        }));
    }

    #[test]
    fn json_round_trip_revalidates() {
        let profile = inspect(&Inventory::default(), &snapshot(), &HashMap::new(), Some(7));
        let json = profile.to_json().unwrap();
        assert_eq!(HealthProfile::from_json(&json).unwrap(), profile);
        assert!(HealthProfile::from_json("not json").is_err());
    }
}
