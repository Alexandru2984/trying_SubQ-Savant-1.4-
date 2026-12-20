//! Comparable benchmark campaigns across local and remote sessions.
//!
//! A campaign is *metadata*. Creating or recording one never authorizes a
//! remote benchmark: remote steps carry the collector request identity and
//! remain subject to the local owner's Ed25519 grant and the agent's policy.
//!
//! Intended and actual configurations are kept separate, interrupted or
//! partially completed campaigns are represented explicitly, and comparison
//! refuses to equate steps with different workloads, platforms or firmware
//! revisions without documenting the difference.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Maximum steps in one campaign.
pub const MAX_STEPS: usize = 64;
/// Maximum serialized campaign size.
pub const MAX_CAMPAIGN_BYTES: usize = 1024 * 1024;
/// Maximum intended benchmark duration.
pub const MAX_DURATION_MS: u64 = 300_000;
/// Maximum threads.
pub const MAX_THREADS: u32 = 64;
/// Current campaign format.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CampaignError {
    #[error("campaign is malformed: {0}")]
    Malformed(String),
    #[error("campaign has too many steps ({0}, maximum {MAX_STEPS})")]
    TooManySteps(usize),
    #[error("campaign exceeds the {MAX_CAMPAIGN_BYTES} byte limit")]
    TooLarge,
    #[error("duplicate step id {0:?}")]
    DuplicateStep(String),
    #[error("invalid step {step}: {reason}")]
    InvalidStep { step: String, reason: String },
    #[error("invalid status transition from {from:?} to {to:?}")]
    InvalidTransition {
        from: CampaignStepStatus,
        to: CampaignStepStatus,
    },
}

/// Where a campaign step runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepSource {
    Local,
    Remote,
}

impl StepSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

/// Lifecycle of one step. Terminal states are explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignStepStatus {
    Planned,
    Submitted,
    PendingAuthorization,
    Authorized,
    Running,
    Completed,
    Failed,
    Rejected,
    Expired,
    Interrupted,
    Cancelled,
}

impl CampaignStepStatus {
    pub const ALL: [Self; 11] = [
        Self::Planned,
        Self::Submitted,
        Self::PendingAuthorization,
        Self::Authorized,
        Self::Running,
        Self::Completed,
        Self::Failed,
        Self::Rejected,
        Self::Expired,
        Self::Interrupted,
        Self::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Submitted => "submitted",
            Self::PendingAuthorization => "pending_authorization",
            Self::Authorized => "authorized",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Failed
                | Self::Rejected
                | Self::Expired
                | Self::Interrupted
                | Self::Cancelled
        )
    }

    /// Whether a transition is a legitimate forward move.
    pub fn can_transition_to(self, next: Self) -> bool {
        use CampaignStepStatus::*;
        if self.is_terminal() {
            return false;
        }
        matches!(
            (self, next),
            (Planned, Submitted)
                | (Planned, Cancelled)
                | (Planned, Interrupted)
                | (Submitted, PendingAuthorization)
                | (Submitted, Authorized)
                | (Submitted, Rejected)
                | (Submitted, Expired)
                | (Submitted, Interrupted)
                | (Submitted, Cancelled)
                | (PendingAuthorization, Authorized)
                | (PendingAuthorization, Rejected)
                | (PendingAuthorization, Expired)
                | (PendingAuthorization, Interrupted)
                | (PendingAuthorization, Cancelled)
                | (Authorized, Running)
                | (Authorized, Interrupted)
                | (Authorized, Cancelled)
                | (Authorized, Expired)
                | (Running, Completed)
                | (Running, Failed)
                | (Running, Interrupted)
                | (Running, Cancelled)
        )
    }
}

/// Requested benchmark configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntendedConfiguration {
    pub workload: String,
    pub workload_version: u32,
    pub duration_ms: u64,
    pub threads: u32,
    #[serde(default)]
    pub warm_up: bool,
    #[serde(default = "default_repeats")]
    pub repeats: u32,
}

fn default_repeats() -> u32 {
    1
}

/// What actually ran, when known.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActualConfiguration {
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    #[serde(default)]
    pub ended_at_ms: Option<u64>,
    #[serde(default)]
    pub throughput_ops_per_sec: Option<f64>,
    #[serde(default)]
    pub latency_ns: Option<f64>,
    #[serde(default)]
    pub result_digest: Option<String>,
}

/// Conditions that may confound a comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conditions {
    #[serde(default)]
    pub platform_identity: Option<String>,
    #[serde(default)]
    pub firmware_revision: Option<String>,
    #[serde(default)]
    pub power_source: Option<String>,
    #[serde(default)]
    pub os_version: Option<String>,
    #[serde(default)]
    pub sampling_policy: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// One campaign step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CampaignStep {
    pub step_id: String,
    pub source: StepSource,
    /// Collector host for remote steps; absent for local steps.
    #[serde(default)]
    pub host_id: Option<String>,
    /// Collector benchmark request identity for remote steps.
    #[serde(default)]
    pub request_id: Option<String>,
    pub status: CampaignStepStatus,
    pub intended: IntendedConfiguration,
    #[serde(default)]
    pub actual: ActualConfiguration,
    #[serde(default)]
    pub conditions: Conditions,
    /// Where the metadata came from (for example `local_benchmark_results`
    /// or `collector_benchmark_request`).
    pub provenance: String,
    #[serde(default)]
    pub status_history: Vec<(u64, CampaignStepStatus)>,
}

impl CampaignStep {
    /// Apply a status transition, recording it with a timestamp.
    pub fn transition(
        &mut self,
        next: CampaignStepStatus,
        at_ms: u64,
    ) -> Result<(), CampaignError> {
        if !self.status.can_transition_to(next) {
            return Err(CampaignError::InvalidTransition {
                from: self.status,
                to: next,
            });
        }
        self.status = next;
        self.status_history.push((at_ms, next));
        Ok(())
    }
}

/// Whole campaign.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CampaignPlan {
    pub format_version: u32,
    pub campaign_id: String,
    pub name: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<CampaignStep>,
}

impl CampaignPlan {
    /// Bounded validation before persistence or comparison.
    pub fn validate(&self) -> Result<(), CampaignError> {
        if self.format_version != FORMAT_VERSION {
            return Err(CampaignError::Malformed(format!(
                "unsupported format version {}",
                self.format_version
            )));
        }
        if self.campaign_id.is_empty()
            || self.campaign_id.len() > 128
            || !self
                .campaign_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return Err(CampaignError::Malformed("invalid campaign id".into()));
        }
        if self.name.trim().is_empty() || self.name.len() > 256 {
            return Err(CampaignError::Malformed("invalid campaign name".into()));
        }
        if self.description.len() > 4096 {
            return Err(CampaignError::Malformed("description is too long".into()));
        }
        if self.steps.len() > MAX_STEPS {
            return Err(CampaignError::TooManySteps(self.steps.len()));
        }
        let mut ids = BTreeSet::new();
        for step in &self.steps {
            if !ids.insert(step.step_id.clone()) {
                return Err(CampaignError::DuplicateStep(step.step_id.clone()));
            }
            if step.step_id.is_empty() || step.step_id.len() > 128 {
                return Err(CampaignError::InvalidStep {
                    step: step.step_id.clone(),
                    reason: "invalid step id".into(),
                });
            }
            if step.intended.workload.is_empty() || step.intended.workload.len() > 64 {
                return Err(CampaignError::InvalidStep {
                    step: step.step_id.clone(),
                    reason: "invalid workload".into(),
                });
            }
            if step.intended.duration_ms == 0 || step.intended.duration_ms > MAX_DURATION_MS {
                return Err(CampaignError::InvalidStep {
                    step: step.step_id.clone(),
                    reason: "duration is out of bounds".into(),
                });
            }
            if step.intended.threads == 0 || step.intended.threads > MAX_THREADS {
                return Err(CampaignError::InvalidStep {
                    step: step.step_id.clone(),
                    reason: "threads are out of bounds".into(),
                });
            }
            if step.intended.repeats == 0 || step.intended.repeats > 5 {
                return Err(CampaignError::InvalidStep {
                    step: step.step_id.clone(),
                    reason: "repeats must be 1..=5".into(),
                });
            }
            match step.source {
                StepSource::Local => {
                    if step.host_id.is_some() || step.request_id.is_some() {
                        return Err(CampaignError::InvalidStep {
                            step: step.step_id.clone(),
                            reason: "local steps cannot carry host or request identities".into(),
                        });
                    }
                }
                StepSource::Remote => {
                    if step.host_id.is_none() {
                        return Err(CampaignError::InvalidStep {
                            step: step.step_id.clone(),
                            reason: "remote steps need a host id".into(),
                        });
                    }
                }
            }
            if let Some(value) = step.actual.throughput_ops_per_sec
                && (!value.is_finite() || value < 0.0)
            {
                return Err(CampaignError::InvalidStep {
                    step: step.step_id.clone(),
                    reason: "throughput must be finite and non-negative".into(),
                });
            }
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|error| CampaignError::Malformed(error.to_string()))?;
        if bytes.len() > MAX_CAMPAIGN_BYTES {
            return Err(CampaignError::TooLarge);
        }
        Ok(())
    }

    /// Whether any remote step exists. Such steps still require owner
    /// authorization; a campaign never grants it.
    pub fn has_remote_steps(&self) -> bool {
        self.steps
            .iter()
            .any(|step| step.source == StepSource::Remote)
    }

    /// Count steps in each terminal state, for partial-campaign reporting.
    pub fn completion(&self) -> (usize, usize) {
        let done = self
            .steps
            .iter()
            .filter(|step| step.status.is_terminal())
            .count();
        (done, self.steps.len())
    }

    /// Build a campaign from completed local benchmark results.
    pub fn from_local_results(
        campaign_id: &str,
        name: &str,
        now_ms: u64,
        results: &[crate::benchmark::BenchmarkResult],
        conditions: Conditions,
    ) -> Self {
        let steps = results
            .iter()
            .enumerate()
            .map(|(index, result)| {
                let actual = ActualConfiguration {
                    duration_ms: Some(result.duration_ms),
                    threads: Some(result.threads as u32),
                    started_at_ms: Some(result.started_at_ms),
                    ended_at_ms: Some(result.run_ended_at_ms),
                    throughput_ops_per_sec: result.throughput_ops_per_sec,
                    latency_ns: result.latency_ns,
                    result_digest: serde_json::to_vec(result)
                        .ok()
                        .map(|bytes| crate::fleet::crypto::sha256_hex(&bytes)),
                };
                CampaignStep {
                    step_id: format!("local-{index}"),
                    source: StepSource::Local,
                    host_id: None,
                    request_id: None,
                    status: if result.error.is_some() {
                        CampaignStepStatus::Failed
                    } else if result.cancelled {
                        CampaignStepStatus::Cancelled
                    } else {
                        CampaignStepStatus::Completed
                    },
                    intended: IntendedConfiguration {
                        workload: result.workload.as_str().into(),
                        workload_version: result.workload_version,
                        duration_ms: result.duration_ms.max(1),
                        threads: (result.threads as u32).max(1),
                        warm_up: false,
                        repeats: result.repeat_count.unwrap_or(1),
                    },
                    actual,
                    conditions: conditions.clone(),
                    provenance: "local_benchmark_results".into(),
                    status_history: Vec::new(),
                }
            })
            .collect();
        Self {
            format_version: FORMAT_VERSION,
            campaign_id: campaign_id.into(),
            name: name.into(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            description: String::new(),
            steps,
        }
    }

    /// Build a campaign from collector benchmark request rows. This only
    /// records what the collector knows; it does not create or authorize jobs.
    pub fn from_collector_requests(
        campaign_id: &str,
        name: &str,
        now_ms: u64,
        rows: &[crate::fleet::storage::BenchmarkRequestRow],
        conditions: Conditions,
    ) -> Self {
        let steps = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let status = match row.status.as_str() {
                    "pending" => CampaignStepStatus::PendingAuthorization,
                    "completed" => CampaignStepStatus::Completed,
                    "failed" => CampaignStepStatus::Failed,
                    "rejected" => CampaignStepStatus::Rejected,
                    "expired" => CampaignStepStatus::Expired,
                    "cancelled" => CampaignStepStatus::Cancelled,
                    _ => CampaignStepStatus::Interrupted,
                };
                CampaignStep {
                    step_id: format!("remote-{index}"),
                    source: StepSource::Remote,
                    host_id: Some(row.host_id.clone()),
                    request_id: Some(row.request_id.clone()),
                    status,
                    intended: IntendedConfiguration {
                        workload: row.workload.clone(),
                        workload_version: 0,
                        duration_ms: row.duration_ms.max(1),
                        threads: row.threads.max(1),
                        warm_up: false,
                        repeats: 1,
                    },
                    actual: ActualConfiguration::default(),
                    conditions: conditions.clone(),
                    provenance: "collector_benchmark_request".into(),
                    status_history: Vec::new(),
                }
            })
            .collect();
        Self {
            format_version: FORMAT_VERSION,
            campaign_id: campaign_id.into(),
            name: name.into(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            description: String::new(),
            steps,
        }
    }
}

/// Why two steps cannot be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncomparableReason {
    DifferentWorkload,
    DifferentWorkloadVersion,
    DifferentPlatform,
    DifferentFirmwareRevision,
    MissingFirmwareRevision,
    MissingResult,
    DifferentDuration,
    DifferentThreads,
    IncompleteStep,
}

impl IncomparableReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DifferentWorkload => "different_workload",
            Self::DifferentWorkloadVersion => "different_workload_version",
            Self::DifferentPlatform => "different_platform",
            Self::DifferentFirmwareRevision => "different_firmware_revision",
            Self::MissingFirmwareRevision => "missing_firmware_revision",
            Self::MissingResult => "missing_result",
            Self::DifferentDuration => "different_duration",
            Self::DifferentThreads => "different_threads",
            Self::IncompleteStep => "incomplete_step",
        }
    }
}

/// One pairwise comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CampaignComparison {
    pub left_step: String,
    pub right_step: String,
    pub comparable: bool,
    pub reasons: Vec<IncomparableReason>,
    pub left_throughput: Option<f64>,
    pub right_throughput: Option<f64>,
    /// Relative difference, only when both values exist and are comparable.
    pub relative_difference: Option<f64>,
    pub notes: Vec<String>,
}

/// Compare every pair of steps, reporting incomparability instead of
/// inferring a firmware-caused change.
pub fn compare_campaign(campaign: &CampaignPlan) -> Vec<CampaignComparison> {
    let mut comparisons = Vec::new();
    for (index, left) in campaign.steps.iter().enumerate() {
        for right in campaign.steps.iter().skip(index + 1) {
            let mut reasons = Vec::new();
            if left.intended.workload != right.intended.workload {
                reasons.push(IncomparableReason::DifferentWorkload);
            }
            if left.intended.workload_version != right.intended.workload_version {
                reasons.push(IncomparableReason::DifferentWorkloadVersion);
            }
            match (
                left.conditions.platform_identity.as_deref(),
                right.conditions.platform_identity.as_deref(),
            ) {
                (Some(a), Some(b)) if a != b => reasons.push(IncomparableReason::DifferentPlatform),
                (None, _) | (_, None) => reasons.push(IncomparableReason::MissingResult),
                _ => {}
            }
            match (
                left.conditions.firmware_revision.as_deref(),
                right.conditions.firmware_revision.as_deref(),
            ) {
                (Some(a), Some(b)) if a != b => {
                    reasons.push(IncomparableReason::DifferentFirmwareRevision)
                }
                (None, _) | (_, None) => reasons.push(IncomparableReason::MissingFirmwareRevision),
                _ => {}
            }
            if left.intended.duration_ms != right.intended.duration_ms {
                reasons.push(IncomparableReason::DifferentDuration);
            }
            if left.intended.threads != right.intended.threads {
                reasons.push(IncomparableReason::DifferentThreads);
            }
            if left.status != CampaignStepStatus::Completed
                || right.status != CampaignStepStatus::Completed
            {
                reasons.push(IncomparableReason::IncompleteStep);
            }
            let left_throughput = left.actual.throughput_ops_per_sec;
            let right_throughput = right.actual.throughput_ops_per_sec;
            if left_throughput.is_none() || right_throughput.is_none() {
                reasons.push(IncomparableReason::MissingResult);
            }
            reasons.sort_by_key(|reason| reason.as_str());
            reasons.dedup();
            let comparable = reasons.is_empty();
            let relative_difference = if comparable {
                match (left_throughput, right_throughput) {
                    (Some(left), Some(right)) if left.abs() > f64::EPSILON => {
                        Some((right - left) / left * 100.0)
                    }
                    _ => None,
                }
            } else {
                None
            };
            let mut notes = Vec::new();
            if reasons.contains(&IncomparableReason::DifferentFirmwareRevision) {
                notes.push(
                    "Firmware revisions differ; this alone does not show that firmware caused a performance change."
                        .to_string(),
                );
            }
            comparisons.push(CampaignComparison {
                left_step: left.step_id.clone(),
                right_step: right.step_id.clone(),
                comparable,
                reasons,
                left_throughput,
                right_throughput,
                relative_difference,
                notes,
            });
        }
    }
    comparisons
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str, source: StepSource, status: CampaignStepStatus) -> CampaignStep {
        CampaignStep {
            step_id: id.into(),
            source,
            host_id: match source {
                StepSource::Remote => Some("h_0123456789abcdef0123456789abcdef".into()),
                StepSource::Local => None,
            },
            request_id: match source {
                StepSource::Remote => Some(format!("req_{id}")),
                StepSource::Local => None,
            },
            status,
            intended: IntendedConfiguration {
                workload: "cpu_integer".into(),
                workload_version: 1,
                duration_ms: 1_000,
                threads: 1,
                warm_up: false,
                repeats: 1,
            },
            actual: ActualConfiguration {
                throughput_ops_per_sec: Some(100.0),
                ..ActualConfiguration::default()
            },
            conditions: Conditions {
                platform_identity: Some("acme|board".into()),
                firmware_revision: Some("1.0".into()),
                ..Conditions::default()
            },
            provenance: "test".into(),
            status_history: Vec::new(),
        }
    }

    fn campaign(steps: Vec<CampaignStep>) -> CampaignPlan {
        CampaignPlan {
            format_version: FORMAT_VERSION,
            campaign_id: "cmp_1".into(),
            name: "test".into(),
            created_at_ms: 1,
            updated_at_ms: 1,
            description: String::new(),
            steps,
        }
    }

    #[test]
    fn bounded_validation_rejects_invalid_steps() {
        let mut plan = campaign(vec![step(
            "a",
            StepSource::Local,
            CampaignStepStatus::Completed,
        )]);
        plan.validate().unwrap();
        plan.steps[0].intended.duration_ms = MAX_DURATION_MS + 1;
        assert!(plan.validate().is_err());
        plan.steps[0].intended.duration_ms = 1_000;
        plan.steps
            .push(step("a", StepSource::Local, CampaignStepStatus::Completed));
        assert_eq!(
            plan.validate(),
            Err(CampaignError::DuplicateStep("a".into()))
        );
        let too_many = campaign(
            (0..=MAX_STEPS)
                .map(|index| {
                    step(
                        &format!("s{index}"),
                        StepSource::Local,
                        CampaignStepStatus::Planned,
                    )
                })
                .collect(),
        );
        assert!(matches!(
            too_many.validate(),
            Err(CampaignError::TooManySteps(_))
        ));
    }

    #[test]
    fn remote_steps_never_authorize_themselves() {
        let plan = campaign(vec![
            step("local", StepSource::Local, CampaignStepStatus::Completed),
            step(
                "remote",
                StepSource::Remote,
                CampaignStepStatus::PendingAuthorization,
            ),
        ]);
        plan.validate().unwrap();
        assert!(plan.has_remote_steps());
        // A campaign is metadata; pending authorization is a state, not a grant.
        assert_eq!(
            plan.steps[1].status,
            CampaignStepStatus::PendingAuthorization
        );
    }

    #[test]
    fn status_transitions_are_forward_only() {
        let mut step = step("a", StepSource::Remote, CampaignStepStatus::Planned);
        step.transition(CampaignStepStatus::Submitted, 10).unwrap();
        step.transition(CampaignStepStatus::PendingAuthorization, 20)
            .unwrap();
        assert!(step.transition(CampaignStepStatus::Running, 30).is_err());
        step.transition(CampaignStepStatus::Authorized, 30).unwrap();
        step.transition(CampaignStepStatus::Running, 40).unwrap();
        step.transition(CampaignStepStatus::Completed, 50).unwrap();
        assert!(step.transition(CampaignStepStatus::Running, 60).is_err());
        assert_eq!(step.status_history.len(), 5);
    }

    #[test]
    fn comparison_refuses_to_attribute_performance_to_firmware() {
        let mut left = step("left", StepSource::Local, CampaignStepStatus::Completed);
        let mut right = step("right", StepSource::Local, CampaignStepStatus::Completed);
        right.conditions.firmware_revision = Some("2.0".into());
        right.actual.throughput_ops_per_sec = Some(120.0);
        let plan = campaign(vec![left.clone(), right.clone()]);
        let comparison = &compare_campaign(&plan)[0];
        assert!(!comparison.comparable);
        assert!(
            comparison
                .reasons
                .contains(&IncomparableReason::DifferentFirmwareRevision)
        );
        assert!(comparison.relative_difference.is_none());
        assert!(
            comparison
                .notes
                .iter()
                .any(|note| note.contains("does not show"))
        );

        left.conditions.firmware_revision = Some("2.0".into());
        right.conditions.firmware_revision = Some("2.0".into());
        left.actual.throughput_ops_per_sec = Some(100.0);
        let plan = campaign(vec![left, right]);
        let comparison = &compare_campaign(&plan)[0];
        assert!(comparison.comparable, "{comparison:?}");
        assert_eq!(comparison.relative_difference, Some(20.0));
    }

    #[test]
    fn partial_campaigns_are_reported_honestly() {
        let plan = campaign(vec![
            step("done", StepSource::Local, CampaignStepStatus::Completed),
            step(
                "interrupted",
                StepSource::Remote,
                CampaignStepStatus::Interrupted,
            ),
            step(
                "pending",
                StepSource::Remote,
                CampaignStepStatus::PendingAuthorization,
            ),
        ]);
        assert_eq!(plan.completion(), (2, 3));
    }
}
