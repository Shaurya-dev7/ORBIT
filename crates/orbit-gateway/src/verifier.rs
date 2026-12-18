//! Kernel-governed Verification Engine (`CAP-012` Step 4.3).
//!
//! Executes deterministic checks (`JsonSchema`, `RequiredKeywords`, `NumericRange`) and
//! optional `LlmJudge` checks strictly through `LlmGateway`, enforcing `INV-05`
//! (`OUTCOME_UNKNOWN` escalation) and bounded remediation replanning.

use std::sync::Arc;

use orbit_core::{
    decide_verification_verdict, evaluate_deterministic_check, AgentId, AgentSpec, AgentStatus,
    AttemptEpoch, BudgetLimits, Capability, CapabilityGrant, CapabilitySet, ContentDigest,
    CoreError, EventKind, ExecutionMode, GrantId, IdempotencyKey, PlanStatus, RoutingMode, TaskId,
    TaskPriority, TaskState, TaskTransitionTrigger, VerificationCheckOutcome,
    VerificationCheckSpec, VerificationId, VerificationVerdict, WildcardPolicy, WorkflowId,
};
use orbit_protocol::{
    RunVerificationRequest, TriggerReplanRequest, VerificationRecordDto, VerificationResponse,
};
use orbit_state::{
    RecordEventParams, RecordVerificationParams, StateError, StateStore, StoredVerification,
    SubmitTaskParams, UpdateExecutionPlanParams,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use crate::planner::PlanningEngine;
use crate::proxy::{GatewayError, LlmGateway, LlmProxyRequest};

const VERIFIER_AGENT_UUID: Uuid = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0002);

#[derive(Debug, Deserialize)]
struct RawJudgeVerdict {
    passed: bool,
    score: u8,
    reason: String,
}

/// Orchestrates deterministic and gateway-mediated LLM verification checks.
pub struct VerificationEngine<S: StateStore + ?Sized> {
    store: Arc<S>,
    gateway: Arc<LlmGateway<S>>,
    planner: Arc<PlanningEngine<S>>,
}

impl<S: StateStore + ?Sized + 'static> VerificationEngine<S> {
    #[must_use]
    pub fn new(
        store: Arc<S>,
        gateway: Arc<LlmGateway<S>>,
        planner: Arc<PlanningEngine<S>>,
    ) -> Self {
        Self {
            store,
            gateway,
            planner,
        }
    }

    /// Runs verification checks against `req.target_output`, records the verdict, and
    /// applies remediation (`TriggerReplan` or `EscalateHuman`) as governed by policy and `INV-05`.
    pub async fn run_verification(
        &self,
        req: RunVerificationRequest,
        now: OffsetDateTime,
    ) -> Result<VerificationResponse, GatewayError> {
        let verification_id = VerificationId::from_uuid(Uuid::new_v4());
        self.store
            .record_event(RecordEventParams {
                workflow_id: req.workflow_id,
                task_id: req.task_id,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::VerificationStarted,
                detail: json!({
                    "verification_id": verification_id,
                    "plan_id": req.plan_id,
                    "check_count": req.policy.checks.len(),
                }),
                ts: now,
            })
            .await?;

        let mut outcomes = Vec::with_capacity(req.policy.checks.len());
        let mut verifier_model_id: Option<String> = None;

        for (idx, spec) in req.policy.checks.iter().enumerate() {
            match spec {
                VerificationCheckSpec::LlmJudge {
                    routing_mode,
                    rubric,
                    acceptance_criteria,
                    min_score,
                } => {
                    let (selected_model, outcome) = self
                        .run_llm_judge(
                            idx,
                            req.workflow_id,
                            &req.target_output,
                            routing_mode,
                            rubric,
                            acceptance_criteria,
                            *min_score,
                            now,
                        )
                        .await?;
                    verifier_model_id = Some(selected_model);
                    outcomes.push(outcome);
                }
                deterministic => {
                    outcomes.push(evaluate_deterministic_check(
                        idx,
                        deterministic,
                        &req.target_output,
                    ));
                }
            }
        }

        let has_unknown_effect = self
            .store
            .workflow_outcome_unknown_effect(req.workflow_id)
            .await?
            .is_some();

        let prior = self
            .store
            .list_verifications_for_workflow(req.workflow_id)
            .await?;
        let remediations_used = prior
            .iter()
            .filter(|v| {
                v.verdict == VerificationVerdict::RemediateReplan && v.plan_id == req.plan_id
            })
            .count() as u32;

        let verdict = decide_verification_verdict(
            &outcomes,
            &req.policy,
            remediations_used,
            has_unknown_effect,
        );
        let detail = summarize_outcomes(&outcomes, verdict, has_unknown_effect);
        let remediation_count = if verdict == VerificationVerdict::RemediateReplan {
            remediations_used + 1
        } else {
            remediations_used
        };

        let stored = self
            .store
            .record_verification(RecordVerificationParams {
                verification_id,
                workflow_id: req.workflow_id,
                plan_id: req.plan_id,
                task_id: req.task_id,
                verdict,
                policy: req.policy,
                outcomes,
                remediation_count,
                verifier_model_id,
                detail: detail.clone(),
                created_at: now,
            })
            .await?;

        let mut replan_triggered_plan = None;
        match verdict {
            VerificationVerdict::Passed => {
                self.store
                    .record_event(RecordEventParams {
                        workflow_id: req.workflow_id,
                        task_id: req.task_id,
                        attempt_epoch: None,
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::VerificationPassed,
                        detail: json!({
                            "verification_id": verification_id,
                            "plan_id": req.plan_id,
                        }),
                        ts: now,
                    })
                    .await?;
                if let Some(pid) = req.plan_id {
                    if let Some(mut stored_plan) = self.store.get_execution_plan(pid).await? {
                        if matches!(
                            stored_plan.plan.status,
                            PlanStatus::Executing | PlanStatus::Validated
                        ) {
                            stored_plan.plan.status = PlanStatus::Completed;
                            let _ = self
                                .store
                                .update_execution_plan(UpdateExecutionPlanParams {
                                    plan: stored_plan.plan,
                                    now,
                                })
                                .await?;
                        }
                    }
                }
            }
            VerificationVerdict::Failed => {
                self.store
                    .record_event(RecordEventParams {
                        workflow_id: req.workflow_id,
                        task_id: req.task_id,
                        attempt_epoch: None,
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::VerificationFailed,
                        detail: json!({
                            "verification_id": verification_id,
                            "detail": detail,
                        }),
                        ts: now,
                    })
                    .await?;
            }
            VerificationVerdict::EscalatedForHuman => {
                self.store
                    .record_event(RecordEventParams {
                        workflow_id: req.workflow_id,
                        task_id: req.task_id,
                        attempt_epoch: None,
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::VerificationEscalated,
                        detail: json!({
                            "verification_id": verification_id,
                            "has_outcome_unknown_effect": has_unknown_effect,
                            "detail": detail,
                        }),
                        ts: now,
                    })
                    .await?;
                if let Some(tid) = req.task_id {
                    if let Some(task) = self.store.get_task(tid).await? {
                        if matches!(
                            task.record.state,
                            TaskState::Running | TaskState::WaitingSync
                        ) {
                            let _ = self
                                .store
                                .transition_task(
                                    tid,
                                    TaskTransitionTrigger::Paused { reason: detail },
                                    None,
                                    now,
                                )
                                .await?;
                        }
                    }
                }
            }
            VerificationVerdict::RemediateReplan => {
                self.store
                    .record_event(RecordEventParams {
                        workflow_id: req.workflow_id,
                        task_id: req.task_id,
                        attempt_epoch: None,
                        execution_mode: ExecutionMode::Live,
                        kind: EventKind::VerificationFailed,
                        detail: json!({
                            "verification_id": verification_id,
                            "remediation": true,
                            "detail": detail,
                        }),
                        ts: now,
                    })
                    .await?;
                if let Some(pid) = req.plan_id {
                    let failed_node_key = req
                        .task_id
                        .map(|t| t.as_uuid().to_string())
                        .unwrap_or_else(|| "verification".to_string());
                    let replanned = self
                        .planner
                        .replan_workflow(
                            pid,
                            TriggerReplanRequest {
                                failed_node_key,
                                failure_reason: detail,
                            },
                            now,
                        )
                        .await?;
                    replan_triggered_plan = Some(replanned);
                }
            }
        }

        Ok(VerificationResponse {
            verification: stored_to_dto(stored),
            replan_triggered_plan,
        })
    }

    pub async fn get_verification(
        &self,
        verification_id: VerificationId,
    ) -> Result<Option<VerificationRecordDto>, StateError> {
        Ok(self
            .store
            .get_verification(verification_id)
            .await?
            .map(stored_to_dto))
    }

    pub async fn list_verifications(
        &self,
        workflow_id: WorkflowId,
    ) -> Result<Vec<VerificationRecordDto>, StateError> {
        Ok(self
            .store
            .list_verifications_for_workflow(workflow_id)
            .await?
            .into_iter()
            .map(stored_to_dto)
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_llm_judge(
        &self,
        check_index: usize,
        workflow_id: WorkflowId,
        target_output: &serde_json::Value,
        routing_mode: &RoutingMode,
        rubric: &str,
        acceptance_criteria: &[String],
        min_score: u8,
        now: OffsetDateTime,
    ) -> Result<(String, VerificationCheckOutcome), GatewayError> {
        let verifier_agent_id = AgentId::from_uuid(VERIFIER_AGENT_UUID);
        let registered_models = self.store.list_models().await?;
        let exp = now + TimeDuration::hours(24);
        let mut verifier_caps = CapabilitySet::new();
        for m in &registered_models {
            if let Ok(cap) = Capability::llm(&m.spec.model_id, WildcardPolicy::Deny) {
                let _ = verifier_caps.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: exp,
                    revoked: false,
                });
            }
        }

        if self
            .store
            .get_agent(verifier_agent_id, "1.0.0")
            .await?
            .is_none()
        {
            let mut ceiling = CapabilitySet::new();
            let _ = ceiling.insert(CapabilityGrant {
                id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::llm("*", WildcardPolicy::AllowExplicit)?,
                expires_at: now + TimeDuration::days(3650),
                revoked: false,
            });
            self.store
                .register_agent(&AgentSpec {
                    agent_id: verifier_agent_id,
                    version: "1.0.0".to_string(),
                    name: "orbit-internal-verifier".to_string(),
                    runtime: "kernel".to_string(),
                    entrypoint: "orbit:verifier".to_string(),
                    capability_ceiling: ceiling,
                    default_budget: BudgetLimits::default(),
                    checkpoint_schema_version: 1,
                    status: AgentStatus::Active,
                    created_at: now,
                })
                .await?;
        }

        let messages = vec![
            json!({
                "role": "system",
                "content": "You are ORBIT's Verification Judge. Return STRICT JSON ONLY: {\"passed\": bool, \"score\": 0..100, \"reason\": string}."
            }),
            json!({
                "role": "user",
                "content": json!({
                    "rubric": rubric,
                    "acceptance_criteria": acceptance_criteria,
                    "min_score": min_score,
                    "target_output": target_output,
                }).to_string()
            }),
        ];

        let base_max_tokens = std::env::var("ORBIT_VERIFIER_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(4096);

        for attempt in 0..2 {
            let max_tokens = if attempt == 0 {
                base_max_tokens
            } else {
                base_max_tokens.saturating_mul(2).min(16_384)
            };
            let verifier_task_id = TaskId::from_uuid(Uuid::new_v4());
            let mut body = json!({
                "model": "auto",
                "temperature": 0.0,
                "max_tokens": max_tokens,
                "routing_policy": routing_mode,
                "messages": messages,
            });
            if self.gateway.should_disable_thinking_on_json() {
                body["chat_template_kwargs"] = json!({ "enable_thinking": false });
            }
            let req_bytes = serde_json::to_vec(&body).map_err(StateError::Serialization)?;
            let req_digest = ContentDigest::new(hex::encode(Sha256::digest(&req_bytes)))?;

            let mut attempt_caps = CapabilitySet::new();
            for g in verifier_caps.grants() {
                let _ = attempt_caps.insert(CapabilityGrant {
                    id: orbit_core::GrantId::from_uuid(Uuid::new_v4()),
                    capability: g.capability.clone(),
                    expires_at: g.expires_at,
                    revoked: g.revoked,
                });
            }

            self.store
                .submit_task(SubmitTaskParams {
                    task_id: verifier_task_id,
                    workflow_id,
                    agent_id: verifier_agent_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "high".to_string(),
                    idempotency_key: IdempotencyKey::new(format!(
                        "verifier-{}",
                        verifier_task_id.as_uuid()
                    ))?,
                    request_digest: req_digest,
                    input_json: json!({ "kind": "verification_judge" }),
                    requested_caps: attempt_caps,
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: Vec::new(),
                    now,
                })
                .await?;
            self.store
                .transition_task(verifier_task_id, TaskTransitionTrigger::Admitted, None, now)
                .await?;
            self.store
                .transition_task(
                    verifier_task_id,
                    TaskTransitionTrigger::Dispatched,
                    None,
                    now,
                )
                .await?;

            let proxy_res = self
                .gateway
                .chat_completions(LlmProxyRequest {
                    task_id: verifier_task_id,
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
                            verifier_task_id,
                            TaskTransitionTrigger::Completed,
                            None,
                            completion_now,
                        )
                        .await;
                    let clean = match crate::extract_llm_json_str(&resp.body) {
                        Ok(c) => c,
                        Err(_reason)
                            if attempt == 0 && crate::is_finish_reason_length(&resp.body) =>
                        {
                            continue;
                        }
                        Err(reason) => {
                            return Err(CoreError::VerificationFailed { reason }.into());
                        }
                    };
                    let parsed: RawJudgeVerdict = serde_json::from_str(&clean).map_err(|e| {
                        CoreError::VerificationFailed {
                            reason: format!("malformed verifier LLM JSON: {e}"),
                        }
                    })?;
                    let passed = parsed.passed && parsed.score >= min_score;
                    return Ok((
                        resp.selected_model,
                        VerificationCheckOutcome {
                            check_index,
                            kind: "llm_judge".to_string(),
                            passed,
                            score: Some(parsed.score),
                            detail: parsed.reason,
                        },
                    ));
                }
                Err(err) => {
                    let _ = self
                        .store
                        .transition_task(
                            verifier_task_id,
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
        Err(CoreError::VerificationFailed {
            reason: "verifier LLM exhausted retry attempts".to_string(),
        }
        .into())
    }
}

fn summarize_outcomes(
    outcomes: &[VerificationCheckOutcome],
    verdict: VerificationVerdict,
    has_unknown: bool,
) -> String {
    let failed: Vec<String> = outcomes
        .iter()
        .filter(|o| !o.passed)
        .map(|o| format!("[#{} {}] {}", o.check_index, o.kind, o.detail))
        .collect();
    if failed.is_empty() {
        format!("all {} verification checks passed", outcomes.len())
    } else if has_unknown {
        format!(
            "verdict={verdict:?} (INV-05 OUTCOME_UNKNOWN): {}",
            failed.join("; ")
        )
    } else {
        format!("verdict={verdict:?}: {}", failed.join("; "))
    }
}

fn stored_to_dto(v: StoredVerification) -> VerificationRecordDto {
    VerificationRecordDto {
        verification_id: v.verification_id,
        workflow_id: v.workflow_id,
        plan_id: v.plan_id,
        task_id: v.task_id,
        verdict: v.verdict,
        policy: v.policy,
        outcomes: v.outcomes,
        remediation_count: v.remediation_count,
        verifier_model_id: v.verifier_model_id,
        detail: v.detail,
        created_at: v.created_at,
    }
}
