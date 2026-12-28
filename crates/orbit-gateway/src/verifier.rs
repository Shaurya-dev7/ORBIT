//! Kernel-governed Verification Engine (`CAP-012` Step 4.3).
//!
//! Executes deterministic checks (`JsonSchema`, `RequiredKeywords`, `NumericRange`) and
//! optional `LlmJudge` checks strictly through `LlmGateway`, enforcing `INV-05`
//! (`OUTCOME_UNKNOWN` escalation) and bounded remediation replanning.

use std::sync::Arc;

use orbit_core::{
    decide_verification_verdict, evaluate_atomic_claim_verdicts, evaluate_deterministic_check,
    select_cross_family_judge_candidates, AgentId, AgentSpec, AgentStatus, AtomicClaimVerdict,
    AttemptEpoch, BudgetLimits, Capability, CapabilityGrant, CapabilitySet, ClaimEntailmentStatus,
    ContentDigest, ContextBundleId, ContextSourceItem, CoreError, EventKind, ExecutionMode,
    GrantId, IdempotencyKey, ModelSpec, PayloadRef, PlanStatus, RoutingMode,
    SurgicalRepairDirective, TaskId, TaskPriority, TaskState, TaskTransitionTrigger, TenantId,
    VerificationCheckOutcome, VerificationCheckSpec, VerificationId, VerificationVerdict,
    WildcardPolicy, WorkflowId,
};
use orbit_protocol::{
    RunVerificationRequest, TriggerReplanRequest, VerificationRecordDto, VerificationResponse,
};
use orbit_state::{
    CreateSteeringDirectiveParams, RecordEventParams, RecordVerificationParams, StateError,
    StateStore, StoredVerification, SubmitTaskParams, UpdateExecutionPlanParams,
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

#[derive(Debug, Deserialize)]
struct RawAtomicClaimsResponse {
    #[serde(default)]
    claims: Vec<RawAtomicClaimItem>,
}

#[derive(Debug, Deserialize)]
struct RawAtomicClaimItem {
    claim_id: String,
    claim_text: String,
    #[serde(default)]
    span_quote: Option<String>,
    status: ClaimEntailmentStatus,
    #[serde(default)]
    witness_source_id: Option<String>,
    #[serde(default)]
    reason: String,
}

fn is_retryable_judge_error(err: &GatewayError) -> bool {
    match err {
        GatewayError::Core(ce) => ce.is_retryable(),
        GatewayError::Upstream {
            status, retryable, ..
        } => *retryable || *status == 429 || *status == 408 || *status >= 500,
        _ => false,
    }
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
        let mut latest_surgical_repair: Option<SurgicalRepairDirective> = None;

        for (idx, spec) in req.policy.checks.iter().enumerate() {
            match spec {
                VerificationCheckSpec::LlmJudge {
                    routing_mode,
                    rubric,
                    acceptance_criteria,
                    min_score,
                    enforce_cross_family,
                    producer_model_id,
                    evidence_context_bundle_id,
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
                            *enforce_cross_family,
                            producer_model_id.as_deref(),
                            *evidence_context_bundle_id,
                            now,
                        )
                        .await?;
                    verifier_model_id = Some(selected_model);
                    outcomes.push(outcome);
                }
                VerificationCheckSpec::AtomicClaims {
                    routing_mode,
                    producer_model_id,
                    enforce_cross_family,
                    evidence_context_bundle_id,
                    max_claims,
                    min_supported_ratio,
                    fail_on_contradiction,
                    allow_labeled_estimates,
                    custom_rubric,
                } => {
                    let (selected_model, outcome, surgical_repair) = self
                        .run_atomic_claims(
                            idx,
                            req.workflow_id,
                            &req.target_output,
                            routing_mode,
                            producer_model_id.as_deref(),
                            *enforce_cross_family,
                            *evidence_context_bundle_id,
                            *max_claims,
                            *min_supported_ratio,
                            *fail_on_contradiction,
                            *allow_labeled_estimates,
                            custom_rubric.as_deref(),
                            now,
                        )
                        .await?;
                    verifier_model_id = Some(selected_model);
                    if let Some(sr) = surgical_repair {
                        latest_surgical_repair = Some(match latest_surgical_repair {
                            None => sr,
                            Some(mut prev) => {
                                // Prefer repair classification when two atomic_claims checks disagree.
                                for c in sr.repair_claims {
                                    prev.preserve_claims.retain(|p| p != &c.claim_text);
                                    if !prev.repair_claims.contains(&c) {
                                        prev.repair_claims.push(c);
                                    }
                                }
                                for c in sr.preserve_claims {
                                    if !prev.repair_claims.iter().any(|r| r.claim_text == c)
                                        && !prev.preserve_claims.contains(&c)
                                    {
                                        prev.preserve_claims.push(c);
                                    }
                                }
                                let mut lines = Vec::new();
                                if !prev.preserve_claims.is_empty() {
                                    lines.push(format!(
                                        "PRESERVE these verified claims verbatim: {}",
                                        prev.preserve_claims.join(" | ")
                                    ));
                                }
                                if !prev.repair_claims.is_empty() {
                                    let repair_texts: Vec<&str> = prev
                                        .repair_claims
                                        .iter()
                                        .map(|r| r.claim_text.as_str())
                                        .collect();
                                    lines.push(format!(
                                        "SURGICALLY FIX OR REMOVE only these unsupported/contradicted claims: {}",
                                        repair_texts.join(" | ")
                                    ));
                                }
                                prev.instructions = lines.join("\n");
                                prev
                            }
                        });
                    }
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
                matches!(
                    v.verdict,
                    VerificationVerdict::RemediateReplan
                        | VerificationVerdict::RetryTaskWithFeedback
                ) && v.plan_id == req.plan_id
                    && (v.verdict == VerificationVerdict::RemediateReplan
                        || v.task_id == req.task_id)
            })
            .count() as u32;

        let mut verdict = decide_verification_verdict(
            &outcomes,
            &req.policy,
            remediations_used,
            has_unknown_effect,
        );
        if verdict == VerificationVerdict::RemediateReplan && req.plan_id.is_none() {
            verdict = VerificationVerdict::Failed;
        }
        let detail = summarize_outcomes(&outcomes, verdict, has_unknown_effect);
        let remediation_count = if matches!(
            verdict,
            VerificationVerdict::RemediateReplan | VerificationVerdict::RetryTaskWithFeedback
        ) {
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

        // Use the atomically persisted verdict so concurrent verification calls cannot
        // both bypass max_remediations and trigger duplicate replans.
        let verdict = stored.verdict;

        let mut replan_triggered_plan = None;
        let mut feedback_directive = None;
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
            VerificationVerdict::RetryTaskWithFeedback => {
                let directive_msg = if let Some(ref sr) = latest_surgical_repair {
                    format!(
                        "Verification failed — apply this surgical repair contract before completing:\n{}\n\nSummary: {detail}",
                        sr.instructions
                    )
                } else {
                    format!(
                        "Verification failed — remediate these exact issues before completing: {detail}"
                    )
                };
                feedback_directive = Some(directive_msg.clone());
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
                            "retry_with_feedback": true,
                            "detail": detail,
                        }),
                        ts: now,
                    })
                    .await?;
                if let Some(tid) = req.task_id {
                    let tenant_id = self
                        .store
                        .get_task_tenant(tid)
                        .await?
                        .unwrap_or_else(TenantId::default_tenant);
                    let rec = self
                        .store
                        .enqueue_steering_directive(CreateSteeringDirectiveParams {
                            tenant_id: tenant_id.clone(),
                            task_id: tid,
                            source: "verification_engine".to_string(),
                            actor: "orbit-verifier".to_string(),
                            message: directive_msg,
                            persistent: false,
                            now,
                        })
                        .await?;
                    let _ = self
                        .store
                        .record_tenant_event(
                            &tenant_id,
                            RecordEventParams {
                                ts: now,
                                workflow_id: req.workflow_id,
                                task_id: Some(tid),
                                attempt_epoch: None,
                                execution_mode: ExecutionMode::Live,
                                kind: EventKind::TaskSteered,
                                detail: json!({
                                    "directive_id": rec.directive_id,
                                    "source": "verification_engine",
                                    "actor": "orbit-verifier",
                                    "verification_id": verification_id,
                                }),
                            },
                        )
                        .await;
                }
            }
        }

        Ok(VerificationResponse {
            verification: stored_to_dto(stored),
            replan_triggered_plan,
            feedback_directive,
            surgical_repair: latest_surgical_repair,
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
        enforce_cross_family: bool,
        producer_model_id: Option<&str>,
        evidence_context_bundle_id: Option<ContextBundleId>,
        now: OffsetDateTime,
    ) -> Result<(String, VerificationCheckOutcome), GatewayError> {
        let verifier_agent_id = AgentId::from_uuid(VERIFIER_AGENT_UUID);
        let registered_models = self.store.list_models().await?;
        let model_specs: Vec<ModelSpec> =
            registered_models.iter().map(|m| m.spec.clone()).collect();

        let candidate_routing_modes: Vec<RoutingMode> = if enforce_cross_family {
            let producer = producer_model_id.ok_or_else(|| CoreError::VerificationFailed {
                reason: "enforce_cross_family=true requires producer_model_id".to_string(),
            })?;
            let cands: Vec<RoutingMode> =
                select_cross_family_judge_candidates(producer, &model_specs)
                    .into_iter()
                    .take(3)
                    .map(|c| RoutingMode::Fixed {
                        model_id: c.model_id.clone(),
                    })
                    .collect();
            if cands.is_empty() {
                return Err(CoreError::VerificationFailed {
                    reason: format!(
                        "enforce_cross_family=true but no distinct-family healthy judge model is available for producer '{producer}'"
                    ),
                }
                .into());
            }
            cands
        } else {
            vec![routing_mode.clone()]
        };

        let authoritative_evidence = if let Some(bundle_id) = evidence_context_bundle_id {
            let bundle = self
                .store
                .get_context_bundle(bundle_id)
                .await?
                .ok_or_else(|| CoreError::VerificationFailed {
                    reason: format!("evidence context bundle '{bundle_id}' not found"),
                })?;
            if bundle.workflow_id != workflow_id {
                return Err(CoreError::VerificationFailed {
                    reason: format!(
                        "evidence context bundle '{bundle_id}' belongs to a different workflow"
                    ),
                }
                .into());
            }
            Some(
                self.extract_bounded_bundle_evidence(&bundle.items, 12_288)
                    .await,
            )
        } else {
            None
        };

        let exp = now + TimeDuration::hours(24);
        let mut verifier_caps = CapabilitySet::new();
        for m in &registered_models {
            if let Ok(cap) = Capability::llm(&m.spec.model_id, WildcardPolicy::Deny) {
                let _ = verifier_caps.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: exp,
                    revoked: false,
                    bound_params: std::collections::BTreeMap::new(),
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
                bound_params: std::collections::BTreeMap::new(),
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

        let sys_prompt = if authoritative_evidence.is_some() {
            "You are ORBIT's Closed-World Evidence Verification Judge. Verify target_output strictly against authoritative_evidence: reject ANY concrete metric, citation, entity, or self-run experiment claim not supported by authoritative_evidence (explicitly labeled derived arithmetic estimates are permitted). Return STRICT JSON ONLY: {\"passed\": bool, \"score\": 0..100, \"reason\": string}."
        } else {
            "You are ORBIT's Verification Judge. Return STRICT JSON ONLY: {\"passed\": bool, \"score\": 0..100, \"reason\": string}."
        };
        let mut user_payload = json!({
            "rubric": rubric,
            "acceptance_criteria": acceptance_criteria,
            "min_score": min_score,
            "target_output": target_output,
        });
        if let Some(ev) = authoritative_evidence {
            if let Some(obj) = user_payload.as_object_mut() {
                obj.insert("authoritative_evidence".to_string(), ev);
            }
        }
        let messages = vec![
            json!({
                "role": "system",
                "content": sys_prompt,
            }),
            json!({
                "role": "user",
                "content": user_payload.to_string()
            }),
        ];

        let base_max_tokens = std::env::var("ORBIT_VERIFIER_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(4096);

        let mut last_err: Option<GatewayError> = None;
        for effective_routing_mode in &candidate_routing_modes {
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
                    "routing_policy": effective_routing_mode,
                    "messages": messages,
                });
                if self.gateway.should_disable_thinking_on_json() {
                    body["chat_template_kwargs"] = json!({ "enable_thinking": false });
                }
                let req_bytes = serde_json::to_vec(&body).map_err(StateError::Serialization)?;
                let req_digest = ContentDigest::new(hex::encode(Sha256::digest(&req_bytes)))?;

                crate::proxy::submit_internal_kernel_task(
                    &*self.store,
                    verifier_agent_id,
                    "orbit-internal-verifier",
                    "orbit:verifier",
                    workflow_id,
                    verifier_task_id,
                    "verifier",
                    req_digest,
                    json!({ "kind": "verification_judge" }),
                    &verifier_caps,
                    BudgetLimits::default(),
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
                                tracing::warn!(
                                    judge_model = %resp.selected_model,
                                    error = %reason,
                                    "llm_judge candidate returned empty/unparseable output; trying next candidate"
                                );
                                last_err = Some(CoreError::VerificationFailed { reason }.into());
                                break;
                            }
                        };
                        let parsed: RawJudgeVerdict = match serde_json::from_str(&clean) {
                            Ok(p) => p,
                            Err(e) => {
                                let reason = format!("malformed verifier LLM JSON: {e}");
                                tracing::warn!(
                                    judge_model = %resp.selected_model,
                                    error = %reason,
                                    "llm_judge candidate returned malformed JSON; trying next candidate"
                                );
                                last_err = Some(CoreError::VerificationFailed { reason }.into());
                                break;
                            }
                        };
                        let passed = parsed.passed && parsed.score >= min_score;
                        return Ok((
                            resp.selected_model,
                            VerificationCheckOutcome {
                                check_index,
                                kind: "llm_judge".to_string(),
                                passed,
                                score: Some(parsed.score),
                                detail: parsed.reason,
                                claims: Vec::new(),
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
                        if is_retryable_judge_error(&err) {
                            tracing::warn!(
                                error = %err,
                                "llm_judge candidate failed transiently; failing over to next cross-family candidate"
                            );
                            last_err = Some(err);
                            break;
                        }
                        return Err(err);
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            CoreError::VerificationFailed {
                reason: "verifier LLM exhausted retry attempts".to_string(),
            }
            .into()
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_atomic_claims(
        &self,
        check_index: usize,
        workflow_id: WorkflowId,
        target_output: &serde_json::Value,
        routing_mode: &RoutingMode,
        producer_model_id: Option<&str>,
        enforce_cross_family: bool,
        evidence_context_bundle_id: ContextBundleId,
        max_claims: usize,
        min_supported_ratio: f64,
        fail_on_contradiction: bool,
        allow_labeled_estimates: bool,
        custom_rubric: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<
        (
            String,
            VerificationCheckOutcome,
            Option<SurgicalRepairDirective>,
        ),
        GatewayError,
    > {
        let bundle = self
            .store
            .get_context_bundle(evidence_context_bundle_id)
            .await?
            .ok_or_else(|| CoreError::VerificationFailed {
                reason: format!("evidence context bundle '{evidence_context_bundle_id}' not found"),
            })?;
        if bundle.workflow_id != workflow_id {
            return Err(CoreError::VerificationFailed {
                reason: format!(
                    "evidence context bundle '{evidence_context_bundle_id}' belongs to a different workflow"
                ),
            }
            .into());
        }
        let authoritative_evidence = self
            .extract_bounded_bundle_evidence(&bundle.items, 8_192)
            .await;

        let verifier_agent_id = AgentId::from_uuid(VERIFIER_AGENT_UUID);
        let registered_models = self.store.list_models().await?;
        let model_specs: Vec<ModelSpec> =
            registered_models.iter().map(|m| m.spec.clone()).collect();

        let candidate_routing_modes: Vec<RoutingMode> = if enforce_cross_family {
            let producer = producer_model_id.ok_or_else(|| CoreError::VerificationFailed {
                reason: "enforce_cross_family=true for atomic_claims requires producer_model_id"
                    .to_string(),
            })?;
            let cands: Vec<RoutingMode> =
                select_cross_family_judge_candidates(producer, &model_specs)
                    .into_iter()
                    .take(3)
                    .map(|c| RoutingMode::Fixed {
                        model_id: c.model_id.clone(),
                    })
                    .collect();
            if cands.is_empty() {
                return Err(CoreError::VerificationFailed {
                    reason: format!(
                        "enforce_cross_family=true for atomic_claims but no distinct-family healthy judge model is available for producer '{producer}'"
                    ),
                }
                .into());
            }
            cands
        } else {
            vec![routing_mode.clone()]
        };

        let exp = now + TimeDuration::hours(24);
        let mut verifier_caps = CapabilitySet::new();
        for m in &registered_models {
            if let Ok(cap) = Capability::llm(&m.spec.model_id, WildcardPolicy::Deny) {
                let _ = verifier_caps.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: exp,
                    revoked: false,
                    bound_params: std::collections::BTreeMap::new(),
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
                bound_params: std::collections::BTreeMap::new(),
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

        let effective_max_claims = max_claims.clamp(1, 64);
        let sys_prompt = concat!(
            "You are ORBIT's Closed-World Atomic Claim Verifier. ",
            "Decompose target_output into minimal, decontextualized empirical claims ",
            "(numbers, model names, latencies, costs, percentages, hardware/experiment assertions, citations) ",
            "with exact short span_quote substrings from target_output. ",
            "Judge each claim independently against authoritative_evidence using ONLY status in ",
            "{\"supported\", \"unsupported\", \"contradicted\", \"labeled_estimate\"}, ",
            "citing witness_source_id when supported or contradicted. ",
            "Return STRICT JSON ONLY: ",
            "{\"claims\": [{\"claim_id\": \"c1\", \"claim_text\": \"...\", \"span_quote\": \"...\", ",
            "\"status\": \"supported|unsupported|contradicted|labeled_estimate\", ",
            "\"witness_source_id\": \"... or null\", \"reason\": \"...\"}]}"
        );
        let mut user_payload = json!({
            "max_claims": effective_max_claims,
            "allow_labeled_estimates": allow_labeled_estimates,
            "target_output": target_output,
            "authoritative_evidence": authoritative_evidence,
        });
        if let Some(rubric) = custom_rubric {
            if let Some(obj) = user_payload.as_object_mut() {
                obj.insert("custom_rubric".to_string(), json!(rubric));
            }
        }
        let messages = vec![
            json!({ "role": "system", "content": sys_prompt }),
            json!({ "role": "user", "content": user_payload.to_string() }),
        ];

        let base_max_tokens = std::env::var("ORBIT_VERIFIER_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(4096);

        let target_has_substantive_text = target_output
            .to_string()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .count()
            > 20;

        let mut last_err: Option<GatewayError> = None;
        for effective_routing_mode in &candidate_routing_modes {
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
                    "routing_policy": effective_routing_mode,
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
                        id: GrantId::from_uuid(Uuid::new_v4()),
                        capability: g.capability.clone(),
                        expires_at: g.expires_at,
                        revoked: g.revoked,
                        bound_params: g.bound_params.clone(),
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
                            "atomic-verifier-{}",
                            verifier_task_id.as_uuid()
                        ))?,
                        request_digest: req_digest,
                        input_json: json!({ "kind": "atomic_claims_verifier" }),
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
                                tracing::warn!(
                                    judge_model = %resp.selected_model,
                                    error = %reason,
                                    "atomic_claims candidate returned empty/unparseable output; trying next candidate"
                                );
                                last_err = Some(CoreError::VerificationFailed { reason }.into());
                                break;
                            }
                        };
                        let parsed: RawAtomicClaimsResponse = match serde_json::from_str(&clean) {
                            Ok(p) => p,
                            Err(e) => {
                                let reason = format!("malformed atomic_claims verifier JSON: {e}");
                                tracing::warn!(
                                    judge_model = %resp.selected_model,
                                    error = %reason,
                                    "atomic_claims candidate returned malformed JSON; trying next candidate"
                                );
                                last_err = Some(CoreError::VerificationFailed { reason }.into());
                                break;
                            }
                        };
                        let valid_source_ids: std::collections::HashSet<String> =
                            authoritative_evidence
                                .as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|e| {
                                            e.get("source_id")
                                                .and_then(|v| v.as_str())
                                                .map(|s| s.trim().to_ascii_lowercase())
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                        let mut decoded_texts = Vec::new();
                        collect_decoded_strings(target_output, &mut decoded_texts);
                        let target_flat = decoded_texts.join("\n").to_ascii_lowercase();
                        let total_claims = parsed.claims.len();
                        let mut verdicts: Vec<AtomicClaimVerdict> = parsed
                            .claims
                            .into_iter()
                            .take(effective_max_claims)
                            .map(|c| {
                                let mut status = c.status;
                                let mut reason = c.reason;
                                if matches!(
                                    status,
                                    ClaimEntailmentStatus::Supported
                                        | ClaimEntailmentStatus::Contradicted
                                ) && !valid_source_ids.is_empty()
                                {
                                    let cited = c
                                        .witness_source_id
                                        .as_deref()
                                        .map(|s| s.trim().to_ascii_lowercase())
                                        .unwrap_or_default();
                                    let bare = cited
                                        .trim_start_matches('[')
                                        .trim_end_matches(']')
                                        .to_string();
                                    let matched = !cited.is_empty()
                                        && (valid_source_ids.contains(&cited)
                                            || valid_source_ids.contains(&format!("[{bare}]"))
                                            || valid_source_ids.contains(&bare));
                                    if !matched {
                                        status = ClaimEntailmentStatus::Unsupported;
                                        reason = format!(
                                            "unverified witness_source_id ({}): {reason}",
                                            c.witness_source_id.as_deref().unwrap_or("missing")
                                        );
                                    }
                                }
                                if status == ClaimEntailmentStatus::Supported {
                                    if let Some(ref q) = c.span_quote {
                                        let qn = q.trim().to_ascii_lowercase();
                                        if !qn.is_empty() && !target_flat.contains(&qn) {
                                            status = ClaimEntailmentStatus::Unsupported;
                                            reason = format!(
                                                "span_quote not found in target_output: {reason}"
                                            );
                                        }
                                    }
                                }
                                AtomicClaimVerdict {
                                    claim_id: c.claim_id,
                                    claim_text: c.claim_text,
                                    span_quote: c.span_quote,
                                    status,
                                    witness_source_id: c.witness_source_id,
                                    reason,
                                }
                            })
                            .collect();
                        if total_claims > effective_max_claims {
                            let omitted = total_claims - effective_max_claims;
                            verdicts.push(AtomicClaimVerdict {
                                claim_id: "truncated".to_string(),
                                claim_text: format!(
                                    "{omitted} claim(s) exceeded max_claims={effective_max_claims}"
                                ),
                                span_quote: None,
                                status: ClaimEntailmentStatus::Unsupported,
                                witness_source_id: None,
                                reason: format!(
                                    "fail-closed: {omitted} claim(s) truncated past max_claims cap"
                                ),
                            });
                        }
                        let (outcome, directive) = evaluate_atomic_claim_verdicts(
                            check_index,
                            &verdicts,
                            target_has_substantive_text,
                            min_supported_ratio,
                            fail_on_contradiction,
                            allow_labeled_estimates,
                        );
                        return Ok((resp.selected_model, outcome, directive));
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
                        if is_retryable_judge_error(&err) {
                            tracing::warn!(
                                error = %err,
                                "atomic_claims candidate failed transiently; failing over to next cross-family candidate"
                            );
                            last_err = Some(err);
                            break;
                        }
                        return Err(err);
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            CoreError::VerificationFailed {
                reason: "atomic_claims verifier LLM exhausted retry attempts".to_string(),
            }
            .into()
        }))
    }

    async fn extract_bounded_bundle_evidence(
        &self,
        items: &[ContextSourceItem],
        max_total_bytes: usize,
    ) -> serde_json::Value {
        let mut out = Vec::new();
        let mut used_bytes = 0usize;

        for (idx, item) in items.iter().enumerate() {
            if used_bytes >= max_total_bytes {
                break;
            }
            let remaining = max_total_bytes.saturating_sub(used_bytes);
            let source_id = format!("[SRC-{:02}]", idx + 1);
            let entry = match item {
                ContextSourceItem::UpstreamSummary {
                    node_key,
                    source_model_id,
                    summary_json,
                    artifact_ref,
                    ..
                } => {
                    let blob_preview = self
                        .read_artifact_excerpt(artifact_ref.as_ref(), remaining.min(3072))
                        .await;
                    json!({
                        "source_id": source_id,
                        "kind": "upstream_summary",
                        "node_key": node_key,
                        "source_model_id": source_model_id,
                        "summary": summary_json,
                        "artifact_excerpt": blob_preview,
                    })
                }
                ContextSourceItem::BlackboardSnippet {
                    scope_kind,
                    scope_id,
                    key,
                    value_preview,
                    artifact_ref,
                    ..
                } => {
                    let blob_preview = self
                        .read_artifact_excerpt(artifact_ref.as_ref(), remaining.min(3072))
                        .await;
                    json!({
                        "source_id": source_id,
                        "kind": "blackboard_snippet",
                        "scope": format!("{scope_kind:?}:{scope_id}/{key}"),
                        "value_preview": value_preview,
                        "artifact_excerpt": blob_preview,
                    })
                }
                ContextSourceItem::ArtifactHandle {
                    label,
                    uri,
                    digest,
                    byte_len,
                    content_hint,
                } => {
                    let pref = PayloadRef::Blob {
                        digest: digest.clone(),
                        media_type: "application/octet-stream".to_string(),
                        byte_len: *byte_len,
                    };
                    let blob_preview = self
                        .read_artifact_excerpt(Some(&pref), remaining.min(3072))
                        .await;
                    json!({
                        "source_id": source_id,
                        "kind": "artifact_handle",
                        "label": label,
                        "uri": uri,
                        "content_hint": content_hint,
                        "artifact_excerpt": blob_preview,
                    })
                }
            };
            let entry_len = serde_json::to_vec(&entry).map(|b| b.len()).unwrap_or(0);
            used_bytes = used_bytes.saturating_add(entry_len);
            out.push(entry);
        }

        serde_json::Value::Array(out)
    }

    async fn read_artifact_excerpt(
        &self,
        pref: Option<&PayloadRef>,
        max_bytes: usize,
    ) -> Option<String> {
        let artifacts = self.gateway.artifacts()?;
        let blob_ref = pref?;
        if !matches!(blob_ref, PayloadRef::Blob { .. }) {
            return None;
        }
        let bytes = artifacts.get_bytes(blob_ref).await.ok()?;
        let slice_len = bytes.len().min(max_bytes);
        let text = String::from_utf8_lossy(&bytes[..slice_len]).to_string();
        Some(text)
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

fn collect_decoded_strings(val: &serde_json::Value, out: &mut Vec<String>) {
    match val {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_decoded_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values() {
                collect_decoded_strings(v, out);
            }
        }
        _ => {}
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
