//! Pure Untrusted Plan & Bounded Replan Validator (`CAP-012`, Step 4.2).
//!
//! The Planning LLM is an untrusted proposer. Every `ExecutionPlan` and `ReplanProposal`
//! MUST pass deterministic validation here before any task enters `QUEUED`.
//! Zero I/O and zero system-clock dependencies.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use crate::capability::{Capability, CapabilitySet};
use crate::comms::SupervisionPolicy;
use crate::dag::{validate_dag, DagFailurePolicy};
use crate::error::CoreError;
use crate::ids::{EffectId, GrantId, PlanId, WorkflowId};
use crate::routing::{RoutingMode, RoutingPreference};
use crate::scheduler::TaskPriority;

/// Lifecycle state of an [`ExecutionPlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Draft,
    Validated,
    Rejected,
    PausedForApproval,
    Executing,
    Replanning,
    Completed,
    Failed,
}

/// Kernel configuration governing planner model routing, bounds, and approval gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannerConfig {
    #[serde(default = "default_planner_routing_mode")]
    pub routing_mode: RoutingMode,
    #[serde(default = "default_max_plan_tasks")]
    pub max_plan_tasks: u32,
    #[serde(default = "default_max_replans")]
    pub max_replans: u32,
    #[serde(default)]
    pub require_human_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_limit_nano_usd: Option<u64>,
    /// Optional explicit model ID to invoke for planning/replanning (overrides automatic routing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner_model_id: Option<String>,
    /// When `true`, concise single-objective goals bypass the LLM planner and emit a 1-task plan (`0` planner tokens).
    #[serde(default)]
    pub auto_short_circuit_simple: bool,
    /// When `true`, completed parent task outputs are bundled and attached to newly ready child tasks on edge unblock.
    #[serde(default)]
    pub auto_inject_parent_context: bool,
}

fn default_planner_routing_mode() -> RoutingMode {
    RoutingMode::Automatic {
        required_capabilities: vec![crate::routing::ModelCapability::Reasoning],
        min_context_tokens: 0,
        max_cost_tier: None,
        prefer: RoutingPreference::LowestCost,
    }
}

const fn default_max_plan_tasks() -> u32 {
    20
}

const fn default_max_replans() -> u32 {
    2
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            routing_mode: default_planner_routing_mode(),
            max_plan_tasks: default_max_plan_tasks(),
            max_replans: default_max_replans(),
            require_human_approval: false,
            budget_limit_nano_usd: None,
            planner_model_id: None,
            auto_short_circuit_simple: false,
            auto_inject_parent_context: false,
        }
    }
}

/// Individual task node proposed by the Planning LLM inside an [`ExecutionPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTaskSpec {
    pub node_key: String,
    pub agent_id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input: serde_json::Value,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub required_capabilities: Vec<Capability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_mode: Option<RoutingMode>,
    #[serde(default)]
    pub priority: TaskPriority,
    #[serde(default)]
    pub estimated_cost_nano_usd: u64,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
}

/// Versioned, kernel-validated execution plan derived from a high-level user goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPlan {
    pub plan_id: PlanId,
    pub workflow_id: WorkflowId,
    pub goal: String,
    pub plan_version: u32,
    pub schema_version: u32,
    pub planner_model_id: String,
    pub tasks: Vec<PlannedTaskSpec>,
    #[serde(default)]
    pub failure_policy: DagFailurePolicy,
    #[serde(default)]
    pub supervision_policy: SupervisionPolicy,
    pub status: PlanStatus,
    #[serde(default)]
    pub replan_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    /// `true` when the planner short-circuited directly to a 1-task plan without calling an LLM.
    #[serde(default)]
    pub short_circuited_single_agent: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Bounded revision proposal emitted by the Planning LLM after a recoverable task failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplanProposal {
    pub from_version: u32,
    pub failed_node_key: String,
    pub reason: String,
    #[serde(default)]
    pub preserved_completed_nodes: Vec<String>,
    pub revised_tasks: Vec<PlannedTaskSpec>,
}

/// Validates an untrusted [`ExecutionPlan`] against kernel safety invariants before
/// any task is admitted or queued:
/// - Non-empty and within `config.max_plan_tasks`
/// - Unique `node_key`s and acyclic DAG edges (`validate_dag`)
/// - Every referenced `agent_id` exists in `registered_agent_ids`
/// - Every task's `required_capabilities` is subsumed by `capability_ceiling` (`INV-06`)
/// - Sum of `estimated_cost_nano_usd` fits within `config.budget_limit_nano_usd` (`INV-04`)
///
/// Returns the topological execution order of `node_key`s on success.
pub fn validate_untrusted_plan(
    plan: &ExecutionPlan,
    config: &PlannerConfig,
    registered_agent_ids: &HashSet<String>,
    capability_ceiling: &CapabilitySet,
    now: OffsetDateTime,
) -> Result<Vec<String>, CoreError> {
    if plan.tasks.is_empty() {
        return Err(CoreError::PlanValidationFailed {
            reason: "plan must contain at least one task".to_string(),
        });
    }
    if plan.tasks.len() > (config.max_plan_tasks as usize) {
        return Err(CoreError::PlanValidationFailed {
            reason: format!(
                "plan has {} tasks, exceeding max_plan_tasks ({})",
                plan.tasks.len(),
                config.max_plan_tasks
            ),
        });
    }

    let mut seen_keys = HashSet::with_capacity(plan.tasks.len());
    let mut nodes = Vec::with_capacity(plan.tasks.len());
    let mut edges = Vec::new();
    let mut total_estimated_cost = 0u64;
    let delegate_expiry = now + TimeDuration::hours(24);

    for task in &plan.tasks {
        let key = task.node_key.trim();
        if key.is_empty() {
            return Err(CoreError::PlanValidationFailed {
                reason: "task node_key must be non-empty".to_string(),
            });
        }
        if !seen_keys.insert(key.to_string()) {
            return Err(CoreError::PlanValidationFailed {
                reason: format!("duplicate node_key '{key}' in plan"),
            });
        }
        if !registered_agent_ids.contains(&task.agent_id) {
            return Err(CoreError::PlanValidationFailed {
                reason: format!(
                    "task '{key}' references unregistered agent_id '{}'",
                    task.agent_id
                ),
            });
        }

        // Enforce INV-06 capability attenuation ceiling
        if !task.required_capabilities.is_empty() {
            let requested: Vec<(GrantId, Capability)> = task
                .required_capabilities
                .iter()
                .map(|cap| (GrantId::from_uuid(Uuid::new_v4()), cap.clone()))
                .collect();
            capability_ceiling
                .delegate(&requested, delegate_expiry, now)
                .map_err(|e| CoreError::PlanCapabilityEscalation {
                    reason: format!("task '{key}' capability denied: {e}"),
                })?;
        }

        total_estimated_cost = total_estimated_cost
            .checked_add(task.estimated_cost_nano_usd)
            .ok_or_else(|| CoreError::BudgetOverflow {
                reason: "sum of plan task estimated costs overflowed u64".to_string(),
            })?;

        nodes.push(task.node_key.clone());
        for dep in &task.depends_on {
            edges.push((dep.clone(), task.node_key.clone()));
        }
    }

    // Enforce DAG acyclicity and valid dependency references
    let topo_order = validate_dag(&nodes, &edges)?;

    // Enforce INV-04 plan budget ceiling
    if let Some(limit) = config.budget_limit_nano_usd {
        if total_estimated_cost > limit {
            return Err(CoreError::PlanBudgetExceeded {
                estimated_nano_usd: total_estimated_cost,
                limit_nano_usd: limit,
            });
        }
    }

    Ok(topo_order)
}

/// Validates whether a workflow is eligible for bounded replanning (`INV-05` + `max_replans`).
pub fn validate_replan_eligibility(
    current_replan_count: u32,
    max_replans: u32,
    outcome_unknown_effect: Option<EffectId>,
) -> Result<(), CoreError> {
    if let Some(effect_id) = outcome_unknown_effect {
        return Err(CoreError::BlindRetryForbidden { effect_id });
    }
    if current_replan_count >= max_replans {
        return Err(CoreError::PlanReplanLimitExceeded {
            replan_count: current_replan_count,
            max_replans,
        });
    }
    Ok(())
}

/// Guards transitions to [`PlanStatus::Completed`] against `INV-05`:
/// a plan MUST NOT be marked `Completed` while any external side effect in its
/// workflow remains in `OUTCOME_UNKNOWN`.
pub fn validate_plan_completion(
    plan: &ExecutionPlan,
    has_unresolved_outcome_unknown: bool,
    outcome_unknown_effect: Option<EffectId>,
) -> Result<(), CoreError> {
    if has_unresolved_outcome_unknown {
        return Err(CoreError::BlindRetryForbidden {
            effect_id: outcome_unknown_effect.unwrap_or_else(|| EffectId::from_uuid(Uuid::nil())),
        });
    }
    if !matches!(plan.status, PlanStatus::Executing | PlanStatus::Validated) {
        return Err(CoreError::PlanInvalidState {
            reason: format!(
                "plan {} in status {:?} cannot transition to Completed",
                plan.plan_id, plan.status
            ),
        });
    }
    Ok(())
}

/// Deterministic goal complexity score used to skip multi-agent LLM planning on simple goals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplexityAssessment {
    pub score: u8,
    pub single_agent_recommended: bool,
    #[serde(default)]
    pub reasons: Vec<String>,
}

/// Deterministically assesses goal complexity (`0..=100`) without I/O or system clock calls.
///
/// Recommends `single_agent_recommended == true` when a goal is concise, single-objective,
/// has no explicit fan-out or verification stage cues, and `requested_steps_hint <= 1`.
#[must_use]
pub fn assess_goal_complexity(
    goal: &str,
    requested_steps_hint: Option<usize>,
    requires_multi_tool_fanout: bool,
) -> ComplexityAssessment {
    let trimmed = goal.trim();
    let lower = trimmed.to_ascii_lowercase();
    let word_count = trimmed.split_whitespace().count();

    let mut score: u32 = 0;
    let mut reasons = Vec::new();

    if word_count > 60 {
        score += 35;
        reasons.push(format!("long goal ({word_count} words)"));
    } else if word_count > 30 {
        score += 20;
        reasons.push(format!("moderate goal length ({word_count} words)"));
    } else if word_count > 16 {
        score += 10;
    } else {
        reasons.push(format!("concise goal ({word_count} words)"));
    }

    let clause_markers = [";", "\n-", "\n*", "\n1.", "\n2."];
    let clause_hits: usize = clause_markers
        .iter()
        .map(|m| lower.matches(m).count())
        .sum();
    if clause_hits > 0 {
        let add = (clause_hits.min(4) * 12) as u32;
        score += add;
        reasons.push(format!("multiple sub-clauses ({clause_hits})"));
    }

    let multi_step_cues = [
        " then ",
        " and then ",
        " after that ",
        " followed by ",
        " step 1",
        " step 2",
        " phase 1",
        " phase 2",
        " in parallel",
        " fan out",
        " fan-out",
        " cross-verify",
        " audit and ",
        " research and ",
        " verify against",
        " multiple agents",
        " sub-agent",
        " pipeline",
        " dag",
    ];
    let cue_hits: usize = multi_step_cues
        .iter()
        .filter(|c| lower.contains(*c))
        .count();
    if cue_hits > 0 {
        let add = (cue_hits.min(4) * 20) as u32;
        score += add;
        reasons.push(format!("multi-step/verification cues ({cue_hits})"));
    }

    if requires_multi_tool_fanout {
        score += 45;
        reasons.push("requires_multi_tool_fanout=true".to_string());
    }

    if let Some(hint) = requested_steps_hint {
        if hint >= 3 {
            score += 45;
            reasons.push(format!("requested_steps_hint={hint}"));
        } else if hint == 2 {
            score += 30;
            reasons.push("requested_steps_hint=2".to_string());
        } else {
            reasons.push(format!("requested_steps_hint={hint}"));
        }
    }

    let clamped = score.min(100) as u8;
    let single_agent_recommended =
        clamped < 40 && !requires_multi_tool_fanout && requested_steps_hint.is_none_or(|h| h <= 1);
    if single_agent_recommended {
        reasons.push("single-agent fast path eligible".to_string());
    }

    ComplexityAssessment {
        score: clamped,
        single_agent_recommended,
        reasons,
    }
}

/// Truncates `s` to at most `max_bytes` along a valid UTF-8 character boundary.
fn truncate_utf8_safe(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    &s[..end]
}

/// Deterministically extracts bounded, UTF-8-safe `(node_key, summary)` entries from
/// completed parent task outputs without exceeding `max_bytes` across all entries combined.
#[must_use]
pub fn collect_parent_bundle_inputs(
    parent_outputs: &[(String, serde_json::Value)],
    max_bytes: usize,
) -> Vec<(String, String)> {
    if parent_outputs.is_empty() || max_bytes == 0 {
        return Vec::new();
    }

    let mut ordered: Vec<&(String, serde_json::Value)> = parent_outputs.iter().collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));

    let count = ordered.len();
    let per_parent_cap = (max_bytes / count).max(1);
    let mut remaining = max_bytes;
    let mut out = Vec::with_capacity(count);

    for (key, val) in ordered {
        if remaining == 0 {
            break;
        }
        let raw = if let Some(s) = val.get("summary").and_then(|v| v.as_str()) {
            s.to_string()
        } else if let Some(s) = val.get("artifact_ref").and_then(|v| v.as_str()) {
            format!("artifact:{s}")
        } else if let Some(s) = val.as_str() {
            s.to_string()
        } else {
            serde_json::to_string(val).unwrap_or_default()
        };
        let budget = per_parent_cap.min(remaining);
        let clipped = truncate_utf8_safe(raw.trim(), budget);
        remaining = remaining.saturating_sub(clipped.len());
        out.push((key.clone(), clipped.to_string()));
    }

    out
}
