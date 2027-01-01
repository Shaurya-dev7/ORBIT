//! Untrusted LLM Planning Engine & Bounded Replanning Orchestrator (`CAP-012`, Step 4.2).
//!
//! Invokes the Planning LLM exclusively through [`LlmGateway`] (never bypassing
//! capabilities, budgets, or rate limits) and treats all returned `ExecutionPlan`
//! and `ReplanProposal` payloads as untrusted until validated by `orbit-core::planning`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use orbit_core::{
    assess_goal_complexity, evaluate_goal_complexity, validate_replan_eligibility,
    validate_untrusted_plan, AgentId, AgentRoleCard, AgentSpec, AgentStatus, AttemptEpoch,
    BudgetLimits, Capability, CapabilityGrant, CapabilitySet, ContentDigest, CoreError,
    DagFailurePolicy, EventKind, ExecutionMode, ExecutionPlan, GoalExecutionMode,
    GoalRoutingDecision, GrantId, IdempotencyKey, NanoUsd, PlanId, PlanStatus, PlannedTaskSpec,
    PlannerConfig, ReplanProposal, SupervisionPolicy, TaskId, TaskPriority, TaskState,
    TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_protocol::{
    CreatePlanRequest, ExecutionPlanResponse, PlanRevisionDto, TriggerReplanRequest,
};
use orbit_state::{
    DagNodeInsertParams, RecordEventParams, RecordPlanRevisionParams, SaveExecutionPlanParams,
    StateError, StateStore, StoredPlanRevision, SubmitDagParams, UpdateExecutionPlanParams,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use crate::proxy::{GatewayError, LlmGateway, LlmProxyRequest};

const PLANNER_AGENT_UUID: Uuid = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0001);

/// Hardened system prompt instructing the untrusted Planning LLM to emit valid `ExecutionPlan` JSON.
pub const PLANNER_SYSTEM_PROMPT: &str = r#"You are an ORBIT planning proposer. Return ONLY strict JSON matching this exact skeleton:
{
  "tasks": [
    {
      "node_key": "step_1",
      "agent_id": "<uuid from available_agents>",
      "description": "concise task summary",
      "input": {},
      "depends_on": [],
      "required_capabilities": [],
      "priority": "normal",
      "estimated_cost_nano_usd": 100000,
      "acceptance_criteria": ["observable check"]
    }
  ],
  "failure_policy": "fail_fast",
  "supervision_policy": {"kind": "isolate_failed_branch"}
}
CRITICAL: Set "required_capabilities" to [] unless explicitly instructed otherwise. If non-empty, EVERY entry in "required_capabilities" MUST be a valid tagged Capability JSON object (for example {"kind": "llm", "model": "<model-id>"} or {"kind": "fs_write", "path_prefix": "/tmp/out"}), NEVER bare strings like "research" or "system_design"."#;

#[derive(Debug, Deserialize)]
struct RawPlanProposal {
    tasks: Vec<PlannedTaskSpec>,
    #[serde(default)]
    failure_policy: Option<DagFailurePolicy>,
    #[serde(default)]
    supervision_policy: Option<SupervisionPolicy>,
}

/// Kernel-governed Planning Engine orchestrating LLM plan proposals, untrusted validation,
/// human approval gates, and bounded replanning.
pub struct PlanningEngine<S: StateStore + ?Sized> {
    store: Arc<S>,
    gateway: Arc<LlmGateway<S>>,
}

impl<S: StateStore + ?Sized + 'static> PlanningEngine<S> {
    #[must_use]
    pub fn new(store: Arc<S>, gateway: Arc<LlmGateway<S>>) -> Self {
        Self { store, gateway }
    }

    /// Generates an untrusted [`ExecutionPlan`] via `LlmGateway`, validates it against
    /// kernel invariants, persists audit revisions, and optionally submits the DAG.
    pub async fn create_plan(
        &self,
        req: CreatePlanRequest,
        now: OffsetDateTime,
    ) -> Result<ExecutionPlanResponse, GatewayError> {
        let default_tid = orbit_core::TenantId::default_tenant();
        self.create_plan_for_tenant(req, &default_tid, now).await
    }

    /// Tenant-scoped variant of [`Self::create_plan`] ensuring the workflow, planner task,
    /// and BYOK gateway lookup all execute under `tenant_id`.
    pub async fn create_plan_for_tenant(
        &self,
        req: CreatePlanRequest,
        tenant_id: &orbit_core::TenantId,
        now: OffsetDateTime,
    ) -> Result<ExecutionPlanResponse, GatewayError> {
        let plan_id = PlanId::from_uuid(Uuid::new_v4());
        let workflow_id = req
            .workflow_id
            .unwrap_or_else(|| WorkflowId::from_uuid(Uuid::new_v4()));

        let wf_limits = BudgetLimits {
            cost_nano_usd: req
                .planner_config
                .budget_limit_nano_usd
                .map(NanoUsd::try_from_u64)
                .transpose()?,
            ..Default::default()
        };
        self.store
            .ensure_workflow(workflow_id, &wf_limits, now)
            .await?;
        if tenant_id.as_str() != orbit_core::DEFAULT_TENANT_ID {
            self.store
                .set_workflow_tenant(workflow_id, tenant_id)
                .await?;
        }

        let ceiling_grants: Vec<CapabilityGrant> = req
            .capability_ceiling
            .iter()
            .map(|g| CapabilityGrant {
                id: g.grant_id,
                capability: g.capability.clone(),
                expires_at: g.expires_at,
                revoked: false,
                bound_params: g.bound_params.clone(),
            })
            .collect();
        let mut ceiling_set = CapabilitySet::new();
        for g in &ceiling_grants {
            ceiling_set.insert(g.clone())?;
        }

        let (agents_map, allowed_agent_ids) = self
            .load_active_agents(req.available_agent_ids.as_deref())
            .await?;

        let mut agent_summary: Vec<serde_json::Value> = Vec::with_capacity(agents_map.len());
        for a in agents_map.values() {
            let role_card = self
                .store
                .get_agent_role_card(a.agent_id, &a.version)
                .await
                .ok()
                .flatten();
            let mut obj = json!({
                "agent_id": a.agent_id,
                "name": a.name,
                "runtime": a.runtime,
                "version": a.version,
            });
            if let Some(card) = role_card {
                if !card.description.is_empty() {
                    obj["description"] = json!(card.description);
                }
                if !card.skills.is_empty() {
                    obj["skills"] = json!(card.skills);
                }
                if let Some(schema) = card.input_schema {
                    obj["input_schema"] = schema;
                }
            }
            agent_summary.push(obj);
        }

        let complexity = assess_goal_complexity(&req.goal, None, false);
        let mut plan = if req.planner_config.auto_short_circuit_simple
            && complexity.single_agent_recommended
            && !agents_map.is_empty()
        {
            let mut candidates: Vec<(AgentSpec, AgentRoleCard)> =
                Vec::with_capacity(agents_map.len());
            for a in agents_map.values() {
                let card = self
                    .store
                    .get_agent_role_card(a.agent_id, &a.version)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                candidates.push((a.clone(), card));
            }
            let chosen_id = match evaluate_goal_complexity(
                &req.goal,
                &candidates,
                GoalExecutionMode::ForceSingleAgent,
            ) {
                GoalRoutingDecision::SingleAgentFastPath { agent_id, .. } => agent_id.to_string(),
                GoalRoutingDecision::MultiAgentDag { .. } => candidates[0].0.agent_id.to_string(),
            };
            ExecutionPlan {
                plan_id,
                workflow_id,
                goal: req.goal.clone(),
                plan_version: 1,
                schema_version: 1,
                planner_model_id: "kernel:short-circuit".to_string(),
                tasks: vec![PlannedTaskSpec {
                    node_key: "step_1".to_string(),
                    agent_id: chosen_id,
                    description: req.goal.clone(),
                    input: json!({ "goal": req.goal }),
                    depends_on: Vec::new(),
                    required_capabilities: Vec::new(),
                    routing_mode: None,
                    priority: TaskPriority::Normal,
                    estimated_cost_nano_usd: 0,
                    acceptance_criteria: Vec::new(),
                }],
                failure_policy: DagFailurePolicy::FailFast,
                supervision_policy: SupervisionPolicy::IsolateFailedBranch,
                status: PlanStatus::Draft,
                replan_count: 0,
                rejection_reason: None,
                short_circuited_single_agent: true,
                created_at: now,
            }
        } else {
            let prompt_messages = vec![
                json!({
                    "role": "system",
                    "content": PLANNER_SYSTEM_PROMPT,
                }),
                json!({
                    "role": "user",
                    "content": serde_json::to_string(&json!({
                        "goal": req.goal,
                        "available_agents": agent_summary,
                        "max_plan_tasks": req.planner_config.max_plan_tasks,
                    })).map_err(StateError::Serialization)?
                }),
            ];

            let (selected_model, raw_content) = self
                .invoke_planner_llm(
                    workflow_id,
                    tenant_id,
                    &req.planner_config,
                    &wf_limits,
                    prompt_messages,
                    now,
                )
                .await?;

            match parse_plan_proposal(
                plan_id,
                workflow_id,
                &req.goal,
                1,
                &selected_model,
                &raw_content,
                now,
            ) {
                Ok(p) => p,
                Err(err) => {
                    let rejected = ExecutionPlan {
                        plan_id,
                        workflow_id,
                        goal: req.goal.clone(),
                        plan_version: 1,
                        schema_version: 1,
                        planner_model_id: selected_model.clone(),
                        tasks: Vec::new(),
                        failure_policy: DagFailurePolicy::FailFast,
                        supervision_policy: SupervisionPolicy::IsolateFailedBranch,
                        status: PlanStatus::Rejected,
                        replan_count: 0,
                        rejection_reason: Some(err.to_string()),
                        short_circuited_single_agent: false,
                        created_at: now,
                    };
                    self.persist_rejected_plan(
                        &rejected,
                        &req.planner_config,
                        &ceiling_grants,
                        err.to_string(),
                        now,
                    )
                    .await?;
                    return Err(err.into());
                }
            }
        };

        self.record_plan_event(
            workflow_id,
            EventKind::PlanProposed,
            json!({
                "plan_id": plan.plan_id,
                "plan_version": plan.plan_version,
                "planner_model_id": plan.planner_model_id,
                "task_count": plan.tasks.len(),
            }),
            now,
        )
        .await?;

        if let Err(err) = validate_untrusted_plan(
            &plan,
            &req.planner_config,
            &allowed_agent_ids,
            &ceiling_set,
            now,
        ) {
            plan.status = PlanStatus::Rejected;
            plan.rejection_reason = Some(err.to_string());
            self.persist_rejected_plan(
                &plan,
                &req.planner_config,
                &ceiling_grants,
                err.to_string(),
                now,
            )
            .await?;
            return Err(err.into());
        }

        plan.status = if req.planner_config.require_human_approval || !req.auto_execute {
            PlanStatus::PausedForApproval
        } else {
            PlanStatus::Executing
        };

        self.store
            .save_execution_plan(SaveExecutionPlanParams {
                plan: plan.clone(),
                planner_config: req.planner_config.clone(),
                capability_ceiling: ceiling_grants.clone(),
                now,
            })
            .await?;
        let rev = self
            .store
            .record_plan_revision(RecordPlanRevisionParams {
                revision_id: Uuid::new_v4(),
                plan_id: plan.plan_id,
                plan_version: plan.plan_version,
                planner_model_id: plan.planner_model_id.clone(),
                status: plan.status,
                plan: plan.clone(),
                reason: Some("validated against kernel invariants".to_string()),
                now,
            })
            .await?;
        self.record_plan_event(
            workflow_id,
            EventKind::PlanValidated,
            json!({ "plan_id": plan.plan_id, "plan_version": plan.plan_version }),
            now,
        )
        .await?;

        let submitted_task_ids_by_node = if plan.status == PlanStatus::Executing {
            self.submit_plan_dag(&plan, &agents_map, &ceiling_set, now)
                .await?
        } else {
            BTreeMap::new()
        };

        Ok(ExecutionPlanResponse {
            plan,
            revisions: vec![revision_to_dto(rev)],
            submitted_task_ids_by_node,
        })
    }

    /// Approves a `PausedForApproval` plan, re-validates it against current kernel state,
    /// and submits its DAG into `QUEUED`.
    pub async fn approve_plan(
        &self,
        plan_id: PlanId,
        now: OffsetDateTime,
    ) -> Result<ExecutionPlanResponse, GatewayError> {
        let stored = self
            .store
            .get_execution_plan(plan_id)
            .await?
            .ok_or(CoreError::PlanNotFound { plan_id })?;

        if stored.plan.status != PlanStatus::PausedForApproval {
            return Err(CoreError::PlanInvalidState {
                reason: format!(
                    "plan {} is {:?}, expected PausedForApproval",
                    plan_id, stored.plan.status
                ),
            }
            .into());
        }

        let mut ceiling_set = CapabilitySet::new();
        for g in &stored.capability_ceiling {
            ceiling_set.insert(g.clone())?;
        }
        let (agents_map, allowed_agent_ids) = self.load_active_agents(None).await?;

        validate_untrusted_plan(
            &stored.plan,
            &stored.planner_config,
            &allowed_agent_ids,
            &ceiling_set,
            now,
        )?;

        let mut updated_plan = stored.plan.clone();
        updated_plan.status = PlanStatus::Executing;
        self.store
            .update_execution_plan(UpdateExecutionPlanParams {
                plan: updated_plan.clone(),
                now,
            })
            .await?;

        self.store
            .record_plan_revision(RecordPlanRevisionParams {
                revision_id: Uuid::new_v4(),
                plan_id,
                plan_version: updated_plan.plan_version,
                planner_model_id: updated_plan.planner_model_id.clone(),
                status: PlanStatus::Executing,
                plan: updated_plan.clone(),
                reason: Some("human approval granted".to_string()),
                now,
            })
            .await?;
        self.record_plan_event(
            updated_plan.workflow_id,
            EventKind::PlanApproved,
            json!({ "plan_id": plan_id, "plan_version": updated_plan.plan_version }),
            now,
        )
        .await?;

        let submitted = self
            .submit_plan_dag(&updated_plan, &agents_map, &ceiling_set, now)
            .await?;
        let revisions = self
            .store
            .list_plan_revisions(plan_id)
            .await?
            .into_iter()
            .map(revision_to_dto)
            .collect();

        Ok(ExecutionPlanResponse {
            plan: updated_plan,
            revisions,
            submitted_task_ids_by_node: submitted,
        })
    }

    /// Rejects a `PausedForApproval` plan without submitting its DAG.
    pub async fn reject_plan(
        &self,
        plan_id: PlanId,
        reason: Option<String>,
        now: OffsetDateTime,
    ) -> Result<ExecutionPlanResponse, GatewayError> {
        let stored = self
            .store
            .get_execution_plan(plan_id)
            .await?
            .ok_or(CoreError::PlanNotFound { plan_id })?;

        if stored.plan.status != PlanStatus::PausedForApproval {
            return Err(CoreError::PlanInvalidState {
                reason: format!(
                    "plan {} is {:?}, expected PausedForApproval",
                    plan_id, stored.plan.status
                ),
            }
            .into());
        }

        let reject_reason = reason
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "human approval rejected".to_string());

        let mut updated_plan = stored.plan.clone();
        updated_plan.status = PlanStatus::Rejected;
        self.store
            .update_execution_plan(UpdateExecutionPlanParams {
                plan: updated_plan.clone(),
                now,
            })
            .await?;

        self.store
            .record_plan_revision(RecordPlanRevisionParams {
                revision_id: Uuid::new_v4(),
                plan_id,
                plan_version: updated_plan.plan_version,
                planner_model_id: updated_plan.planner_model_id.clone(),
                status: PlanStatus::Rejected,
                plan: updated_plan.clone(),
                reason: Some(reject_reason.clone()),
                now,
            })
            .await?;
        self.record_plan_event(
            updated_plan.workflow_id,
            EventKind::PlanRejected,
            json!({
                "plan_id": plan_id,
                "plan_version": updated_plan.plan_version,
                "reason": reject_reason,
            }),
            now,
        )
        .await?;

        let revisions = self
            .store
            .list_plan_revisions(plan_id)
            .await?
            .into_iter()
            .map(revision_to_dto)
            .collect();

        Ok(ExecutionPlanResponse {
            plan: updated_plan,
            revisions,
            submitted_task_ids_by_node: BTreeMap::new(),
        })
    }

    /// Triggers bounded replanning on a workflow failure while preserving completed outputs
    /// and strictly enforcing `INV-05` (`OUTCOME_UNKNOWN`) and `max_replans`.
    pub async fn replan_workflow(
        &self,
        plan_id: PlanId,
        req: TriggerReplanRequest,
        now: OffsetDateTime,
    ) -> Result<ExecutionPlanResponse, GatewayError> {
        let tenant_id = self
            .store
            .get_plan_tenant(plan_id)
            .await?
            .unwrap_or_else(orbit_core::TenantId::default_tenant);
        self.replan_workflow_for_tenant(plan_id, req, &tenant_id, now)
            .await
    }

    /// Tenant-scoped variant of [`Self::replan_workflow`].
    pub async fn replan_workflow_for_tenant(
        &self,
        plan_id: PlanId,
        req: TriggerReplanRequest,
        tenant_id: &orbit_core::TenantId,
        now: OffsetDateTime,
    ) -> Result<ExecutionPlanResponse, GatewayError> {
        let stored = self
            .store
            .get_execution_plan(plan_id)
            .await?
            .ok_or(CoreError::PlanNotFound { plan_id })?;

        let unknown_eff = self
            .store
            .workflow_outcome_unknown_effect(stored.plan.workflow_id)
            .await?;
        validate_replan_eligibility(
            stored.plan.replan_count,
            stored.planner_config.max_replans,
            unknown_eff,
        )?;

        let summary = self
            .store
            .get_workflow_summary(stored.plan.workflow_id)
            .await?;
        let mut completed_outputs: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        if let Some(ref wf) = summary {
            for t in &wf.tasks {
                if t.record.state == TaskState::Completed {
                    if let Some(ref node_key) = t.dag_node_key {
                        completed_outputs.insert(
                            node_key.clone(),
                            t.output_json.clone().unwrap_or(serde_json::Value::Null),
                        );
                    }
                }
            }
        }

        let (agents_map, allowed_agent_ids) = self.load_active_agents(None).await?;
        let mut ceiling_set = CapabilitySet::new();
        for g in &stored.capability_ceiling {
            ceiling_set.insert(g.clone())?;
        }

        let wf_limits = self
            .store
            .get_workflow_limits(stored.plan.workflow_id)
            .await?
            .unwrap_or_default();

        let prompt_messages = vec![
            json!({
                "role": "system",
                "content": "You are an ORBIT bounded replanner. Return ONLY strict JSON matching {\"from_version\": integer, \"failed_node_key\": string, \"reason\": string, \"preserved_completed_nodes\": [string], \"revised_tasks\": [{\"node_key\": string, \"agent_id\": uuid, \"description\": string, \"input\": object, \"depends_on\": [string], \"required_capabilities\": [], \"priority\": \"normal\", \"estimated_cost_nano_usd\": integer, \"acceptance_criteria\": [string]}]}."
            }),
            json!({
                "role": "user",
                "content": serde_json::to_string(&json!({
                    "goal": stored.plan.goal,
                    "from_version": stored.plan.plan_version,
                    "failed_node_key": req.failed_node_key,
                    "failure_reason": req.failure_reason,
                    "completed_nodes": completed_outputs.keys().collect::<Vec<_>>(),
                    "available_agents": agents_map.keys().collect::<Vec<_>>(),
                })).map_err(StateError::Serialization)?
            }),
        ];

        let (selected_model, raw_content) = self
            .invoke_planner_llm(
                stored.plan.workflow_id,
                tenant_id,
                &stored.planner_config,
                &wf_limits,
                prompt_messages,
                now,
            )
            .await?;

        let proposal = parse_replan_proposal(&raw_content)?;
        let next_version = stored.plan.plan_version + 1;
        let next_replan_count = stored.plan.replan_count + 1;

        let mut revised_plan = ExecutionPlan {
            plan_id,
            workflow_id: stored.plan.workflow_id,
            goal: stored.plan.goal.clone(),
            plan_version: next_version,
            schema_version: stored.plan.schema_version,
            planner_model_id: selected_model,
            tasks: proposal.revised_tasks,
            failure_policy: stored.plan.failure_policy,
            supervision_policy: stored.plan.supervision_policy,
            status: PlanStatus::Executing,
            replan_count: next_replan_count,
            rejection_reason: None,
            short_circuited_single_agent: false,
            created_at: stored.plan.created_at,
        };

        // Inject outputs of preserved completed nodes directly and prune their edges
        // before `validate_untrusted_plan` / `submit_dag` so dependencies on already
        // completed nodes are satisfied without failing `DAG_INVALID_REFERENCE`.
        let mut submittable_plan = revised_plan.clone();
        for task in &mut submittable_plan.tasks {
            let mut preserved_deps = serde_json::Map::new();
            task.depends_on.retain(|dep| {
                if let Some(out) = completed_outputs.get(dep) {
                    preserved_deps.insert(dep.clone(), out.clone());
                    false
                } else {
                    true
                }
            });
            if !preserved_deps.is_empty() {
                if let Some(obj) = task.input.as_object_mut() {
                    obj.insert(
                        "preserved_dependency_outputs".to_string(),
                        serde_json::Value::Object(preserved_deps),
                    );
                }
            }
        }

        if let Err(err) = validate_untrusted_plan(
            &submittable_plan,
            &stored.planner_config,
            &allowed_agent_ids,
            &ceiling_set,
            now,
        ) {
            revised_plan.status = PlanStatus::Rejected;
            revised_plan.rejection_reason = Some(err.to_string());
            self.store
                .record_plan_revision(RecordPlanRevisionParams {
                    revision_id: Uuid::new_v4(),
                    plan_id,
                    plan_version: next_version,
                    planner_model_id: revised_plan.planner_model_id.clone(),
                    status: PlanStatus::Rejected,
                    plan: revised_plan.clone(),
                    reason: Some(err.to_string()),
                    now,
                })
                .await?;
            self.record_plan_event(
                stored.plan.workflow_id,
                EventKind::PlanRejected,
                json!({ "plan_id": plan_id, "plan_version": next_version, "reason": err.to_string() }),
                now,
            )
            .await?;
            return Err(err.into());
        }

        self.store
            .update_execution_plan(UpdateExecutionPlanParams {
                plan: revised_plan.clone(),
                now,
            })
            .await?;
        self.store
            .record_plan_revision(RecordPlanRevisionParams {
                revision_id: Uuid::new_v4(),
                plan_id,
                plan_version: next_version,
                planner_model_id: revised_plan.planner_model_id.clone(),
                status: PlanStatus::Executing,
                plan: revised_plan.clone(),
                reason: Some(format!(
                    "replan after '{}': {}",
                    req.failed_node_key, proposal.reason
                )),
                now,
            })
            .await?;
        self.record_plan_event(
            revised_plan.workflow_id,
            EventKind::PlanReplanTriggered,
            json!({
                "plan_id": plan_id,
                "plan_version": next_version,
                "replan_count": next_replan_count,
                "failed_node_key": req.failed_node_key,
            }),
            now,
        )
        .await?;

        let submitted = self
            .submit_plan_dag(&submittable_plan, &agents_map, &ceiling_set, now)
            .await?;
        let revisions = self
            .store
            .list_plan_revisions(plan_id)
            .await?
            .into_iter()
            .map(revision_to_dto)
            .collect();

        Ok(ExecutionPlanResponse {
            plan: revised_plan,
            revisions,
            submitted_task_ids_by_node: submitted,
        })
    }

    pub async fn get_plan(
        &self,
        plan_id: PlanId,
    ) -> Result<Option<ExecutionPlanResponse>, StateError> {
        let Some(stored) = self.store.get_execution_plan(plan_id).await? else {
            return Ok(None);
        };
        let revisions = self
            .store
            .list_plan_revisions(plan_id)
            .await?
            .into_iter()
            .map(revision_to_dto)
            .collect();
        let mut task_ids_by_node = BTreeMap::new();
        if let Some(wf) = self
            .store
            .get_workflow_summary(stored.plan.workflow_id)
            .await?
        {
            for t in wf.tasks {
                if let Some(k) = t.dag_node_key {
                    task_ids_by_node.insert(k, t.record.id);
                }
            }
        }
        Ok(Some(ExecutionPlanResponse {
            plan: stored.plan,
            revisions,
            submitted_task_ids_by_node: task_ids_by_node,
        }))
    }

    pub async fn list_plans(&self) -> Result<Vec<ExecutionPlan>, StateError> {
        let plans = self.store.list_execution_plans().await?;
        Ok(plans.into_iter().map(|p| p.plan).collect())
    }

    pub async fn list_plans_for_tenant(
        &self,
        tenant_id: &orbit_core::TenantId,
    ) -> Result<Vec<ExecutionPlan>, StateError> {
        let plans = self
            .store
            .list_execution_plans_for_tenant(tenant_id)
            .await?;
        Ok(plans.into_iter().map(|p| p.plan).collect())
    }

    async fn load_active_agents(
        &self,
        filter_ids: Option<&[AgentId]>,
    ) -> Result<(HashMap<String, AgentSpec>, HashSet<String>), StateError> {
        let all_agents = self.store.list_agents().await?;
        let filter_set: Option<HashSet<AgentId>> =
            filter_ids.map(|ids| ids.iter().copied().collect());
        let mut by_id = HashMap::new();
        let mut allowed_ids = HashSet::new();
        for a in all_agents {
            if a.status != AgentStatus::Active || a.agent_id.as_uuid() == PLANNER_AGENT_UUID {
                continue;
            }
            if let Some(ref f) = filter_set {
                if !f.contains(&a.agent_id) {
                    continue;
                }
            }
            let key = a.agent_id.to_string();
            allowed_ids.insert(key.clone());
            by_id.entry(key).or_insert(a);
        }
        Ok((by_id, allowed_ids))
    }

    async fn invoke_planner_llm(
        &self,
        workflow_id: WorkflowId,
        tenant_id: &orbit_core::TenantId,
        planner_cfg: &PlannerConfig,
        wf_limits: &BudgetLimits,
        messages: Vec<serde_json::Value>,
        now: OffsetDateTime,
    ) -> Result<(String, String), GatewayError> {
        let planner_agent_id = AgentId::from_uuid(PLANNER_AGENT_UUID);
        let registered_models = self.store.list_models().await?;
        let exp = now + TimeDuration::hours(24);
        let mut planner_caps = CapabilitySet::new();
        for m in &registered_models {
            if let Ok(cap) = Capability::llm(&m.spec.model_id, WildcardPolicy::Deny) {
                let _ = planner_caps.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: exp,
                    revoked: false,
                    bound_params: std::collections::BTreeMap::new(),
                });
            }
        }
        let explicit_model: Option<&str> = planner_cfg
            .planner_model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(mid) = explicit_model {
            if let Ok(cap) = Capability::llm(mid, WildcardPolicy::Deny) {
                let _ = planner_caps.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: exp,
                    revoked: false,
                    bound_params: std::collections::BTreeMap::new(),
                });
            }
        }
        if let Some(fixed_id) = fixed_or_fallback_model_ids(&planner_cfg.routing_mode) {
            for mid in fixed_id {
                if let Ok(cap) = Capability::llm(&mid, WildcardPolicy::Deny) {
                    let _ = planner_caps.insert(CapabilityGrant {
                        id: GrantId::from_uuid(Uuid::new_v4()),
                        capability: cap,
                        expires_at: exp,
                        revoked: false,
                        bound_params: std::collections::BTreeMap::new(),
                    });
                }
            }
        }

        let base_max_tokens = std::env::var("ORBIT_PLANNER_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(4096);

        let mut selected_model = String::new();
        let mut raw_content = String::new();
        for attempt in 0..2 {
            let max_tokens = if attempt == 0 {
                base_max_tokens
            } else {
                base_max_tokens.saturating_mul(2).min(16_384)
            };
            let planner_task_id = TaskId::from_uuid(Uuid::new_v4());
            let mut body = if let Some(mid) = explicit_model {
                json!({
                    "model": mid,
                    "temperature": 0.0,
                    "max_tokens": max_tokens,
                    "messages": messages,
                })
            } else {
                json!({
                    "model": "auto",
                    "temperature": 0.0,
                    "max_tokens": max_tokens,
                    "routing_policy": planner_cfg.routing_mode,
                    "messages": messages,
                })
            };
            if self.gateway.should_disable_thinking_on_json() {
                body["chat_template_kwargs"] = json!({ "enable_thinking": false });
            }
            let req_bytes = serde_json::to_vec(&body).map_err(StateError::Serialization)?;
            let req_digest = ContentDigest::new(hex::encode(Sha256::digest(&req_bytes)))?;

            crate::proxy::submit_internal_kernel_task(
                &*self.store,
                planner_agent_id,
                "orbit-internal-planner",
                "orbit:planner",
                workflow_id,
                planner_task_id,
                "planner",
                req_digest,
                json!({ "internal_planner": true }),
                &planner_caps,
                wf_limits.clone(),
                now,
            )
            .await?;
            if tenant_id.as_str() != orbit_core::DEFAULT_TENANT_ID {
                self.store
                    .set_workflow_tenant(workflow_id, tenant_id)
                    .await?;
                self.store
                    .set_task_tenant(planner_task_id, tenant_id)
                    .await?;
            }

            let proxy_res = self
                .gateway
                .chat_completions(LlmProxyRequest {
                    task_id: planner_task_id,
                    attempt_epoch: AttemptEpoch::new(1),
                    step_key: None,
                    priority: TaskPriority::High,
                    body,
                })
                .await;

            let completion_now = OffsetDateTime::now_utc();
            match proxy_res {
                Ok(resp) => {
                    let _ = self
                        .store
                        .transition_task(
                            planner_task_id,
                            TaskTransitionTrigger::Completed,
                            None,
                            completion_now,
                        )
                        .await;
                    match extract_message_content(&resp.body) {
                        Ok(content) => {
                            selected_model = resp.selected_model;
                            raw_content = content;
                            break;
                        }
                        Err(_err) if attempt == 0 && crate::is_finish_reason_length(&resp.body) => {
                            continue;
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
                Err(err) => {
                    let _ = self
                        .store
                        .transition_task(
                            planner_task_id,
                            TaskTransitionTrigger::Failed {
                                reason: err.to_string(),
                            },
                            None,
                            completion_now,
                        )
                        .await;
                    return Err(err);
                }
            }
        }
        Ok((selected_model, raw_content))
    }

    async fn persist_rejected_plan(
        &self,
        plan: &ExecutionPlan,
        config: &PlannerConfig,
        ceiling: &[CapabilityGrant],
        reason: String,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.store
            .save_execution_plan(SaveExecutionPlanParams {
                plan: plan.clone(),
                planner_config: config.clone(),
                capability_ceiling: ceiling.to_vec(),
                now,
            })
            .await?;
        self.store
            .record_plan_revision(RecordPlanRevisionParams {
                revision_id: Uuid::new_v4(),
                plan_id: plan.plan_id,
                plan_version: plan.plan_version,
                planner_model_id: plan.planner_model_id.clone(),
                status: PlanStatus::Rejected,
                plan: plan.clone(),
                reason: Some(reason.clone()),
                now,
            })
            .await?;
        self.record_plan_event(
            plan.workflow_id,
            EventKind::PlanRejected,
            json!({
                "plan_id": plan.plan_id,
                "plan_version": plan.plan_version,
                "reason": reason,
            }),
            now,
        )
        .await
    }

    async fn submit_plan_dag(
        &self,
        plan: &ExecutionPlan,
        agents_map: &HashMap<String, AgentSpec>,
        ceiling_set: &CapabilitySet,
        now: OffsetDateTime,
    ) -> Result<BTreeMap<String, TaskId>, StateError> {
        self.store
            .set_workflow_supervision_policy(plan.workflow_id, plan.supervision_policy, now)
            .await?;

        let exp = now + TimeDuration::hours(24);
        let mut nodes = Vec::with_capacity(plan.tasks.len());
        for t in &plan.tasks {
            let spec =
                agents_map
                    .get(&t.agent_id)
                    .ok_or_else(|| CoreError::PlanValidationFailed {
                        reason: format!("agent '{}' not active", t.agent_id),
                    })?;
            let granted = if t.required_capabilities.is_empty() {
                CapabilitySet::new()
            } else {
                let pairs: Vec<(GrantId, Capability)> = t
                    .required_capabilities
                    .iter()
                    .map(|c| (GrantId::from_uuid(Uuid::new_v4()), c.clone()))
                    .collect();
                ceiling_set.delegate(&pairs, exp, now)?
            };
            let task_budget = if t.estimated_cost_nano_usd > 0 {
                BudgetLimits {
                    cost_nano_usd: Some(NanoUsd::try_from_u64(t.estimated_cost_nano_usd)?),
                    ..Default::default()
                }
            } else {
                BudgetLimits::default()
            };
            let canonical = serde_json::to_vec(&t)?;
            let digest = ContentDigest::new(hex::encode(Sha256::digest(&canonical)))?;
            let prio_str = match t.priority {
                TaskPriority::Low => "low",
                TaskPriority::Normal => "normal",
                TaskPriority::High => "high",
                TaskPriority::Critical => "critical",
            };
            nodes.push(DagNodeInsertParams {
                node_key: t.node_key.clone(),
                task_id: TaskId::from_uuid(Uuid::new_v4()),
                agent_id: spec.agent_id,
                agent_version: spec.version.clone(),
                priority: prio_str.to_string(),
                idempotency_key: IdempotencyKey::new(format!(
                    "plan-{}-v{}-{}",
                    plan.plan_id, plan.plan_version, t.node_key
                ))?,
                request_digest: digest,
                input_json: t.input.clone(),
                depends_on: t.depends_on.clone(),
                requested_caps: granted,
                budget_limits: task_budget,
                deadline_at: None,
                required_tags: Vec::new(),
            });
        }

        let res = self
            .store
            .submit_dag(SubmitDagParams {
                workflow_id: plan.workflow_id,
                failure_policy: plan.failure_policy,
                nodes,
                traceparent: None,
                now,
            })
            .await?;

        self.record_plan_event(
            plan.workflow_id,
            EventKind::PlanSubmitted,
            json!({
                "plan_id": plan.plan_id,
                "plan_version": plan.plan_version,
                "submitted_tasks": res.task_ids_by_node.len(),
            }),
            now,
        )
        .await?;

        Ok(res.task_ids_by_node)
    }

    async fn record_plan_event(
        &self,
        workflow_id: WorkflowId,
        kind: EventKind,
        detail: serde_json::Value,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        self.store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind,
                detail,
            })
            .await
    }
}

fn fixed_or_fallback_model_ids(mode: &orbit_core::RoutingMode) -> Option<Vec<String>> {
    match mode {
        orbit_core::RoutingMode::Fixed { model_id } => Some(vec![model_id.clone()]),
        orbit_core::RoutingMode::Fallback {
            primary_model_id,
            fallback_model_ids,
            ..
        } => {
            let mut ids = vec![primary_model_id.clone()];
            ids.extend(fallback_model_ids.iter().cloned());
            Some(ids)
        }
        orbit_core::RoutingMode::Automatic { .. } => None,
    }
}

fn extract_message_content(resp_body: &serde_json::Value) -> Result<String, CoreError> {
    crate::extract_llm_json_str(resp_body).map_err(|reason| CoreError::PlanSchemaInvalid { reason })
}

fn parse_plan_proposal(
    plan_id: PlanId,
    workflow_id: WorkflowId,
    goal: &str,
    plan_version: u32,
    planner_model_id: &str,
    raw: &str,
    now: OffsetDateTime,
) -> Result<ExecutionPlan, CoreError> {
    let proposal: RawPlanProposal =
        serde_json::from_str(raw.trim()).map_err(|e| CoreError::PlanSchemaInvalid {
            reason: format!("invalid ExecutionPlan JSON: {e}"),
        })?;
    Ok(ExecutionPlan {
        plan_id,
        workflow_id,
        goal: goal.to_string(),
        plan_version,
        schema_version: 1,
        planner_model_id: planner_model_id.to_string(),
        tasks: proposal.tasks,
        failure_policy: proposal
            .failure_policy
            .unwrap_or(DagFailurePolicy::FailFast),
        supervision_policy: proposal
            .supervision_policy
            .unwrap_or(SupervisionPolicy::IsolateFailedBranch),
        status: PlanStatus::Draft,
        replan_count: 0,
        rejection_reason: None,
        short_circuited_single_agent: false,
        created_at: now,
    })
}

fn parse_replan_proposal(raw: &str) -> Result<ReplanProposal, CoreError> {
    serde_json::from_str(raw.trim()).map_err(|e| CoreError::PlanSchemaInvalid {
        reason: format!("invalid ReplanProposal JSON: {e}"),
    })
}

fn revision_to_dto(r: StoredPlanRevision) -> PlanRevisionDto {
    PlanRevisionDto {
        revision_id: r.revision_id,
        plan_id: r.plan_id,
        plan_version: r.plan_version,
        planner_model_id: r.planner_model_id,
        status: r.status,
        plan: r.plan,
        reason: r.reason,
        created_at: r.created_at,
    }
}
