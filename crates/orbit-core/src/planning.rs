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
