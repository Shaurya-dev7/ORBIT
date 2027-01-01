//! Kernel-governed Verification Engine (`CAP-012` Step 4.3).
//!
//! Executes deterministic checks (`JsonSchema`, `RequiredKeywords`, `NumericRange`) and
//! optional `LlmJudge` checks strictly through `LlmGateway`, enforcing `INV-05`
//! (`OUTCOME_UNKNOWN` escalation) and bounded remediation replanning.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use orbit_core::{
    aggregate_cascade_summaries, decide_verification_verdict, evaluate_atomic_claim_verdicts,
    evaluate_deterministic_check, normalize_model_family, rank_cross_family_judge_models_with_tpm,
    select_top_evidence_slices, validate_plan_completion,
    verify_claim_deterministically_with_options, AgentId, AtomicClaimVerdict, AttemptEpoch,
    BudgetLimits, Capability, CapabilityGrant, CapabilitySet, ClaimEntailmentStatus, ContentDigest,
    ContextBundleId, ContextSourceItem, CoreError, DeterministicCheckStatus, EventKind,
    EvidenceSourceSlice, ExecutionMode, GrantId, ModelSpec, PayloadRef, PlanStatus,
    ProviderCircuitMode, RoutingMode, SurgicalRepairDirective, TaskId, TaskPriority, TaskState,
    TaskTransitionTrigger, TenantId, VerificationCascadeSummary, VerificationCheckOutcome,
    VerificationCheckSpec, VerificationId, VerificationVerdict, WildcardPolicy, WorkflowId,
};
use orbit_protocol::{
    RunVerificationRequest, TriggerReplanRequest, VerificationRecordDto, VerificationResponse,
};
use orbit_state::{
    CreateSteeringDirectiveParams, RecordEventParams, RecordVerificationParams, StateError,
    StateStore, StoredVerification, UpdateExecutionPlanParams,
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
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    uncertain: bool,
}

#[derive(Debug, Deserialize)]
struct RawAtomicClaimsResponse {
    #[serde(default)]
    claims: Vec<RawAtomicClaimItem>,
}

#[derive(Debug, Deserialize)]
struct RawAtomicClaimItem {
    #[serde(default)]
    claim_id: String,
    claim_text: String,
    #[serde(default)]
    span_quote: Option<String>,
    #[serde(default = "default_raw_claim_status")]
    status: ClaimEntailmentStatus,
    #[serde(default)]
    witness_source_id: Option<String>,
    #[serde(default)]
    reason: String,
}

const fn default_raw_claim_status() -> ClaimEntailmentStatus {
    ClaimEntailmentStatus::Unsupported
}

#[derive(Debug, Deserialize)]
struct RawSmallVerifierClaimVerdict {
    status: String,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    uncertain: bool,
    #[serde(default)]
    witness_source_id: Option<String>,
    #[serde(default)]
    reason: String,
}

fn is_retryable_judge_error(err: &GatewayError) -> bool {
    match err {
        GatewayError::Core(ce) => ce.is_retryable(),
        GatewayError::AllProvidersCoolingDown { .. } => true,
        GatewayError::Upstream {
            status, retryable, ..
        } => *retryable || *status == 429 || *status == 408 || *status >= 500,
        GatewayError::Configuration { status, .. } => *status == 429 || *status >= 500,
        _ => false,
    }
}

fn candidate_label(mode: &RoutingMode) -> String {
    match mode {
        RoutingMode::Fixed { model_id } => model_id.clone(),
        RoutingMode::Fallback {
            primary_model_id, ..
        } => primary_model_id.clone(),
        RoutingMode::Automatic { .. } => "auto".to_string(),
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
        let mut fail_closed_cross_family = false;

        for (idx, spec) in req.policy.checks.iter().enumerate() {
            match spec {
                VerificationCheckSpec::LlmJudge {
                    routing_mode,
                    rubric,
                    acceptance_criteria,
                    min_score,
                    enforce_cross_family,
                    strict_cross_family,
                    producer_model_id,
                    small_verifier_model_id,
                    evidence_context_bundle_id,
                } => {
                    let (selected_model, outcome, strict_exhausted) = self
                        .run_llm_judge(
                            idx,
                            req.workflow_id,
                            &req.target_output,
                            routing_mode,
                            rubric,
                            acceptance_criteria,
                            *min_score,
                            *enforce_cross_family,
                            *strict_cross_family,
                            producer_model_id.as_deref(),
                            small_verifier_model_id.as_deref(),
                            *evidence_context_bundle_id,
                            now,
                        )
                        .await?;
                    if let Some(model_used) = selected_model {
                        verifier_model_id = Some(model_used);
                    }
                    if strict_exhausted {
                        fail_closed_cross_family = true;
                    }
                    outcomes.push(outcome);
                }
                VerificationCheckSpec::AtomicClaims {
                    routing_mode,
                    producer_model_id,
                    enforce_cross_family,
                    strict_cross_family,
                    evidence_context_bundle_id,
                    max_claims,
                    min_supported_ratio,
                    fail_on_contradiction,
                    allow_labeled_estimates,
                    strict_numeric_grounding,
                    small_verifier_model_id,
                    custom_rubric,
                } => {
                    let (selected_model, outcome, surgical_repair, strict_exhausted) = self
                        .run_atomic_claims(
                            idx,
                            req.workflow_id,
                            &req.target_output,
                            routing_mode,
                            producer_model_id.as_deref(),
                            *enforce_cross_family,
                            *strict_cross_family,
                            *evidence_context_bundle_id,
                            *max_claims,
                            *min_supported_ratio,
                            *fail_on_contradiction,
                            *allow_labeled_estimates,
                            *strict_numeric_grounding,
                            small_verifier_model_id.as_deref(),
                            custom_rubric.as_deref(),
                            now,
                        )
                        .await?;
                    if let Some(model_used) = selected_model {
                        verifier_model_id = Some(model_used);
                    }
                    if strict_exhausted {
                        fail_closed_cross_family = true;
                    }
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
        if fail_closed_cross_family
            && !matches!(
                verdict,
                VerificationVerdict::Failed | VerificationVerdict::EscalatedForHuman
            )
        {
            verdict = VerificationVerdict::EscalatedForHuman;
        }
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
                            let unknown_eff = self
                                .store
                                .workflow_outcome_unknown_effect(req.workflow_id)
                                .await?;
                            if let Err(inv05_err) = validate_plan_completion(
                                &stored_plan.plan,
                                unknown_eff.is_some(),
                                unknown_eff,
                            ) {
                                let _ = self
                                    .store
                                    .record_event(RecordEventParams {
                                        workflow_id: req.workflow_id,
                                        task_id: req.task_id,
                                        attempt_epoch: None,
                                        execution_mode: ExecutionMode::Live,
                                        kind: EventKind::VerificationEscalated,
                                        detail: json!({
                                            "verification_id": verification_id,
                                            "plan_id": pid,
                                            "inv05_blocked_plan_completion": true,
                                            "reason": inv05_err.to_string(),
                                        }),
                                        ts: now,
                                    })
                                    .await;
                                return Err(inv05_err.into());
                            }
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

        let dto = stored_to_dto(stored);
        let cascade_summary = dto.cascade_summary.clone();
        Ok(VerificationResponse {
            verification: dto,
            replan_triggered_plan,
            feedback_directive,
            surgical_repair: latest_surgical_repair,
            cascade_summary,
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

    async fn load_bundle_evidence_slices(
        &self,
        workflow_id: WorkflowId,
        bundle_id: ContextBundleId,
        max_total_bytes: usize,
    ) -> Result<(Vec<EvidenceSourceSlice>, serde_json::Value), GatewayError> {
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
        Ok(self
            .extract_bounded_bundle_evidence(&bundle.items, max_total_bytes)
            .await)
    }

    async fn build_judge_routing_context(
        &self,
        producer_model_id: Option<&str>,
        enforce_cross_family: bool,
        strict_cross_family: bool,
        routing_mode: &RoutingMode,
        now: OffsetDateTime,
    ) -> Result<(Vec<ModelSpec>, Vec<RoutingMode>, Option<String>), GatewayError> {
        let registered_models = self.store.list_models().await?;
        let model_specs: Vec<ModelSpec> =
            registered_models.iter().map(|m| m.spec.clone()).collect();
        let providers = self.store.list_providers(None).await?;
        let provider_tpm: BTreeMap<String, u32> = providers
            .into_iter()
            .filter_map(|p| {
                p.spec
                    .default_tpm
                    .map(|tpm| (p.spec.provider_id.to_ascii_lowercase(), tpm))
            })
            .collect();

        let health_reg = self.gateway.health_registry();
        let health_snaps = health_reg.snapshot_all(now);
        let mut excluded_providers: HashSet<String> = health_snaps
            .iter()
            .filter(|(_, snap)| snap.circuit_state == "open")
            .map(|(pid, _)| pid.to_ascii_lowercase())
            .collect();
        for m in &model_specs {
            if let Some(ov) = health_reg.get_manual_override(&m.provider, now) {
                if matches!(ov.mode, ProviderCircuitMode::ForceOpen) {
                    excluded_providers.insert(m.provider.to_ascii_lowercase());
                }
            }
        }

        if !enforce_cross_family {
            return Ok((model_specs, vec![routing_mode.clone()], None));
        }

        let Some(producer) = producer_model_id else {
            let reason = "enforce_cross_family=true requires producer_model_id".to_string();
            if strict_cross_family {
                return Ok((model_specs, Vec::new(), Some(reason)));
            }
            return Err(CoreError::VerificationFailed { reason }.into());
        };

        let ranked = rank_cross_family_judge_models_with_tpm(
            producer,
            &model_specs,
            &excluded_providers,
            &provider_tpm,
        );
        let cands: Vec<RoutingMode> = ranked
            .into_iter()
            .take(6)
            .map(|c| RoutingMode::Fixed {
                model_id: c.model_id.clone(),
            })
            .collect();
        if cands.is_empty() {
            let reason =
                format!("no healthy cross-family judge available for producer '{producer}'");
            if strict_cross_family {
                return Ok((model_specs, Vec::new(), Some(reason)));
            }
            return Err(CoreError::VerificationFailed { reason }.into());
        }
        Ok((model_specs, cands, None))
    }

    fn build_verifier_caps(model_specs: &[ModelSpec], now: OffsetDateTime) -> CapabilitySet {
        let exp = now + TimeDuration::hours(24);
        let mut caps = CapabilitySet::new();
        for m in model_specs {
            if let Ok(cap) = Capability::llm(&m.model_id, WildcardPolicy::Deny) {
                let _ = caps.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: exp,
                    revoked: false,
                    bound_params: BTreeMap::new(),
                });
            }
        }
        caps
    }

    fn resolve_tier2_small_verifier(
        &self,
        model_specs: &[ModelSpec],
        small_verifier_model_id: Option<&str>,
        enforce_cross_family: bool,
        producer_model_id: Option<&str>,
        now: OffsetDateTime,
    ) -> Option<String> {
        let small_id = small_verifier_model_id?.trim();
        if small_id.is_empty() {
            return None;
        }
        let spec = model_specs
            .iter()
            .find(|m| m.enabled && m.model_id.eq_ignore_ascii_case(small_id))?;
        if enforce_cross_family {
            if let Some(prod) = producer_model_id {
                let (_, prod_fam) = normalize_model_family(prod);
                let (_, small_fam) = normalize_model_family(&spec.model_id);
                if prod_fam == small_fam || spec.model_id.eq_ignore_ascii_case(prod) {
                    return None;
                }
            }
        }
        if let Some(ov) = self
            .gateway
            .health_registry()
            .get_manual_override(&spec.provider, now)
        {
            if matches!(ov.mode, ProviderCircuitMode::ForceOpen) {
                return None;
            }
        }
        let snap = self
            .gateway
            .health_registry()
            .snapshot_provider(&spec.provider, now);
        if snap.circuit_state == "open" {
            return None;
        }
        Some(spec.model_id.clone())
    }

    #[allow(clippy::too_many_arguments)]
    async fn invoke_verifier_gateway(
        &self,
        workflow_id: WorkflowId,
        idempotency_prefix: &str,
        kind_label: &str,
        verifier_caps: &CapabilitySet,
        routing_mode: &RoutingMode,
        messages: &[serde_json::Value],
        base_max_tokens: u64,
        now: OffsetDateTime,
    ) -> Result<(String, String), GatewayError> {
        let verifier_agent_id = AgentId::from_uuid(VERIFIER_AGENT_UUID);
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

            crate::proxy::submit_internal_kernel_task(
                &*self.store,
                verifier_agent_id,
                "orbit-internal-verifier",
                "orbit:verifier",
                workflow_id,
                verifier_task_id,
                idempotency_prefix,
                req_digest,
                json!({ "kind": kind_label }),
                verifier_caps,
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
                    match crate::extract_llm_json_str(&resp.body) {
                        Ok(clean) => return Ok((resp.selected_model, clean)),
                        Err(_reason)
                            if attempt == 0 && crate::is_finish_reason_length(&resp.body) =>
                        {
                            continue;
                        }
                        Err(reason) => {
                            return Err(CoreError::VerificationFailed { reason }.into());
                        }
                    }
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
        strict_cross_family: bool,
        producer_model_id: Option<&str>,
        small_verifier_model_id: Option<&str>,
        evidence_context_bundle_id: Option<ContextBundleId>,
        now: OffsetDateTime,
    ) -> Result<(Option<String>, VerificationCheckOutcome, bool), GatewayError> {
        let (model_specs, candidate_routing_modes, unavailable_reason) = self
            .build_judge_routing_context(
                producer_model_id,
                enforce_cross_family,
                strict_cross_family,
                routing_mode,
                now,
            )
            .await?;

        let (evidence_slices, authoritative_evidence) =
            if let Some(bundle_id) = evidence_context_bundle_id {
                let (slices, ev_json) = self
                    .load_bundle_evidence_slices(workflow_id, bundle_id, 12_288)
                    .await?;
                (slices, Some(ev_json))
            } else {
                (Vec::new(), None)
            };

        let verifier_caps = Self::build_verifier_caps(&model_specs, now);
        let mut cascade = VerificationCascadeSummary::default();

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
            json!({ "role": "system", "content": sys_prompt }),
            json!({ "role": "user", "content": user_payload.to_string() }),
        ];

        let base_max_tokens = std::env::var("ORBIT_VERIFIER_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(4096);

        // Tier 2 optional fast small verifier pass with isolated evidence slices
        if let Some(small_model) = self.resolve_tier2_small_verifier(
            &model_specs,
            small_verifier_model_id,
            enforce_cross_family,
            producer_model_id,
            now,
        ) {
            let mut tier2_payload = json!({
                "rubric": rubric,
                "acceptance_criteria": acceptance_criteria,
                "min_score": min_score,
                "target_output": target_output,
            });
            if !evidence_slices.is_empty() {
                let claim_probe = target_output.to_string();
                let top_slices =
                    select_top_evidence_slices(&claim_probe, None, &evidence_slices, 2);
                tier2_payload["isolated_evidence"] = json!(top_slices
                    .iter()
                    .map(|s| json!({ "source_id": s.source_id, "content": s.content }))
                    .collect::<Vec<_>>());
            }
            let tier2_msgs = vec![
                json!({
                    "role": "system",
                    "content": "You are ORBIT's Tier-2 Fast Verifier. Judge target_output strictly against isolated_evidence if provided. Return STRICT JSON ONLY: {\"passed\": bool, \"score\": 0..100, \"confidence\": 0.0..1.0, \"uncertain\": bool, \"reason\": string}."
                }),
                json!({ "role": "user", "content": tier2_payload.to_string() }),
            ];
            let small_mode = RoutingMode::Fixed {
                model_id: small_model.clone(),
            };
            if let Ok((used_model, clean)) = self
                .invoke_verifier_gateway(
                    workflow_id,
                    "verifier-t2",
                    "verification_judge_tier2",
                    &verifier_caps,
                    &small_mode,
                    &tier2_msgs,
                    base_max_tokens,
                    now,
                )
                .await
            {
                if let Ok(parsed) = serde_json::from_str::<RawJudgeVerdict>(&clean) {
                    let confident = !parsed.uncertain && parsed.confidence.unwrap_or(1.0) >= 0.75;
                    let non_borderline = parsed.score >= min_score.saturating_add(5)
                        || parsed.score < min_score.saturating_sub(10);
                    if confident && non_borderline {
                        cascade.tier2_resolved = 1;
                        let passed = parsed.passed && parsed.score >= min_score;
                        return Ok((
                            Some(used_model),
                            VerificationCheckOutcome {
                                check_index,
                                kind: "llm_judge".to_string(),
                                passed,
                                score: Some(parsed.score),
                                detail: parsed.reason,
                                claims: Vec::new(),
                                cascade_summary: Some(cascade),
                            },
                            false,
                        ));
                    }
                }
            }
        }

        if let Some(reason) = unavailable_reason {
            return Ok((
                None,
                VerificationCheckOutcome {
                    check_index,
                    kind: "llm_judge".to_string(),
                    passed: false,
                    score: Some(0),
                    detail: reason,
                    claims: Vec::new(),
                    cascade_summary: Some(cascade),
                },
                true,
            ));
        }

        let mut last_err: Option<GatewayError> = None;
        for effective_routing_mode in &candidate_routing_modes {
            let label = candidate_label(effective_routing_mode);
            cascade.tier3_judge_attempts += 1;
            if !cascade.fallback_judges_tried.contains(&label) {
                cascade.fallback_judges_tried.push(label);
            }
            match self
                .invoke_verifier_gateway(
                    workflow_id,
                    "verifier",
                    "verification_judge",
                    &verifier_caps,
                    effective_routing_mode,
                    &messages,
                    base_max_tokens,
                    now,
                )
                .await
            {
                Ok((selected_model, clean)) => {
                    let parsed: RawJudgeVerdict = match serde_json::from_str(&clean) {
                        Ok(p) => p,
                        Err(e) => {
                            let reason = format!("malformed verifier LLM JSON: {e}");
                            tracing::warn!(
                                judge_model = %selected_model,
                                error = %reason,
                                "llm_judge candidate returned malformed JSON; trying next candidate"
                            );
                            last_err = Some(CoreError::VerificationFailed { reason }.into());
                            continue;
                        }
                    };
                    let passed = parsed.passed && parsed.score >= min_score;
                    return Ok((
                        Some(selected_model),
                        VerificationCheckOutcome {
                            check_index,
                            kind: "llm_judge".to_string(),
                            passed,
                            score: Some(parsed.score),
                            detail: parsed.reason,
                            claims: Vec::new(),
                            cascade_summary: Some(cascade),
                        },
                        false,
                    ));
                }
                Err(err) => {
                    if is_retryable_judge_error(&err)
                        || matches!(
                            &err,
                            GatewayError::Core(CoreError::VerificationFailed { .. })
                        )
                    {
                        tracing::warn!(
                            error = %err,
                            "llm_judge candidate failed transiently; failing over to next cross-family candidate"
                        );
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }

        if enforce_cross_family && strict_cross_family {
            let err_msg = last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "all cross-family judges failed".to_string());
            return Ok((
                None,
                VerificationCheckOutcome {
                    check_index,
                    kind: "llm_judge".to_string(),
                    passed: false,
                    score: Some(0),
                    detail: format!("no healthy cross-family judge available: {err_msg}"),
                    claims: Vec::new(),
                    cascade_summary: Some(cascade),
                },
                true,
            ));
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
        strict_cross_family: bool,
        evidence_context_bundle_id: ContextBundleId,
        max_claims: usize,
        min_supported_ratio: f64,
        fail_on_contradiction: bool,
        allow_labeled_estimates: bool,
        strict_numeric_grounding: bool,
        small_verifier_model_id: Option<&str>,
        custom_rubric: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<
        (
            Option<String>,
            VerificationCheckOutcome,
            Option<SurgicalRepairDirective>,
            bool,
        ),
        GatewayError,
    > {
        let (evidence_slices, authoritative_evidence) = self
            .load_bundle_evidence_slices(workflow_id, evidence_context_bundle_id, 8_192)
            .await?;

        let effective_max_claims = max_claims.clamp(1, 64);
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

        let (model_specs, candidate_routing_modes, unavailable_reason) = self
            .build_judge_routing_context(
                producer_model_id,
                enforce_cross_family,
                strict_cross_family,
                routing_mode,
                now,
            )
            .await?;
        let verifier_caps = Self::build_verifier_caps(&model_specs, now);
        let small_model_opt = self.resolve_tier2_small_verifier(
            &model_specs,
            small_verifier_model_id,
            enforce_cross_family,
            producer_model_id,
            now,
        );

        let mut cascade = VerificationCascadeSummary::default();

        // Tier 1 Pre-Filter on structured pre-decomposed claims when caller supplies `target_output.claims`
        if let Some(pre_claims) = extract_pre_decomposed_claims(target_output) {
            let total_claims = pre_claims.len();
            let mut resolved_verdicts: Vec<AtomicClaimVerdict> = Vec::new();
            let mut tier2_queue: Vec<RawAtomicClaimItem> = Vec::new();

            for (idx, item) in pre_claims
                .into_iter()
                .take(effective_max_claims)
                .enumerate()
            {
                let cid = if item.claim_id.trim().is_empty() {
                    format!("c{}", idx + 1)
                } else {
                    item.claim_id.clone()
                };
                let det = verify_claim_deterministically_with_options(
                    &cid,
                    &item.claim_text,
                    item.witness_source_id.as_deref(),
                    item.span_quote.as_deref(),
                    &evidence_slices,
                    strict_numeric_grounding,
                );
                match det.status {
                    DeterministicCheckStatus::VerifiedExact => {
                        cascade.tier1_verified += 1;
                        resolved_verdicts.push(AtomicClaimVerdict {
                            claim_id: cid,
                            claim_text: item.claim_text,
                            span_quote: item.span_quote,
                            status: ClaimEntailmentStatus::Supported,
                            witness_source_id: det.witness_source_id,
                            reason: det.reason,
                            tier_resolved: Some(1),
                        });
                    }
                    DeterministicCheckStatus::ContradictedOrMissing => {
                        cascade.tier1_rejected += 1;
                        resolved_verdicts.push(AtomicClaimVerdict {
                            claim_id: cid,
                            claim_text: item.claim_text,
                            span_quote: item.span_quote,
                            status: ClaimEntailmentStatus::Contradicted,
                            witness_source_id: det.witness_source_id,
                            reason: det.reason,
                            tier_resolved: Some(1),
                        });
                    }
                    DeterministicCheckStatus::NeedsModelVerification => {
                        tier2_queue.push(RawAtomicClaimItem {
                            claim_id: cid,
                            ..item
                        });
                    }
                }
            }

            let mut used_model: Option<String> = None;
            let mut tier3_queue: Vec<RawAtomicClaimItem> = Vec::new();

            // Tier 2 Per-Source Small Verifier
            if !tier2_queue.is_empty() {
                if let Some(ref small_model) = small_model_opt {
                    let small_mode = RoutingMode::Fixed {
                        model_id: small_model.clone(),
                    };
                    for item in tier2_queue {
                        let isolated_slices = select_top_evidence_slices(
                            &item.claim_text,
                            item.witness_source_id.as_deref(),
                            &evidence_slices,
                            2,
                        );
                        let valid_slice_ids: HashSet<String> = isolated_slices
                            .iter()
                            .map(|s| {
                                s.source_id
                                    .trim()
                                    .trim_start_matches('[')
                                    .trim_end_matches(']')
                                    .to_ascii_lowercase()
                            })
                            .collect();
                        let isolated_json: Vec<serde_json::Value> = isolated_slices
                            .iter()
                            .map(|s| json!({ "source_id": s.source_id, "content": s.content }))
                            .collect();
                        let t2_msgs = vec![
                            json!({
                                "role": "system",
                                "content": "You are ORBIT's Tier-2 Per-Source Verifier. Evaluate ONLY the single claim against isolated_evidence. Return STRICT JSON ONLY: {\"status\": \"supported|unsupported|contradicted|labeled_estimate|uncertain\", \"confidence\": 0.0..1.0, \"uncertain\": bool, \"witness_source_id\": \"... or null\", \"reason\": \"...\"}."
                            }),
                            json!({
                                "role": "user",
                                "content": json!({
                                    "claim_id": item.claim_id,
                                    "claim_text": item.claim_text,
                                    "span_quote": item.span_quote,
                                    "witness_source_id": item.witness_source_id,
                                    "allow_labeled_estimates": allow_labeled_estimates,
                                    "isolated_evidence": isolated_json,
                                }).to_string()
                            }),
                        ];
                        if let Ok((m, clean)) = self
                            .invoke_verifier_gateway(
                                workflow_id,
                                "atomic-t2",
                                "atomic_claims_tier2",
                                &verifier_caps,
                                &small_mode,
                                &t2_msgs,
                                base_max_tokens,
                                now,
                            )
                            .await
                        {
                            if let Ok(v2) =
                                serde_json::from_str::<RawSmallVerifierClaimVerdict>(&clean)
                            {
                                let st_lower = v2.status.trim().to_ascii_lowercase();
                                let confident = !v2.uncertain
                                    && v2.confidence.unwrap_or(1.0) >= 0.75
                                    && st_lower != "uncertain";
                                let mapped = match st_lower.as_str() {
                                    "supported" => Some(ClaimEntailmentStatus::Supported),
                                    "unsupported" => Some(ClaimEntailmentStatus::Unsupported),
                                    "contradicted" => Some(ClaimEntailmentStatus::Contradicted),
                                    "labeled_estimate" => {
                                        Some(ClaimEntailmentStatus::LabeledEstimate)
                                    }
                                    _ => None,
                                };
                                if confident {
                                    if let Some(mut st) = mapped {
                                        let cited_raw = v2
                                            .witness_source_id
                                            .clone()
                                            .or_else(|| item.witness_source_id.clone());
                                        let mut reason = v2.reason;
                                        if matches!(
                                            st,
                                            ClaimEntailmentStatus::Supported
                                                | ClaimEntailmentStatus::Contradicted
                                        ) && !valid_slice_ids.is_empty()
                                        {
                                            let cited_norm = cited_raw
                                                .as_deref()
                                                .unwrap_or("")
                                                .trim()
                                                .trim_start_matches('[')
                                                .trim_end_matches(']')
                                                .to_ascii_lowercase();
                                            if cited_norm.is_empty()
                                                || !valid_slice_ids.contains(&cited_norm)
                                            {
                                                st = ClaimEntailmentStatus::Unsupported;
                                                reason = format!(
                                                    "unverified tier-2 witness_source_id ({}): {reason}",
                                                    cited_raw.as_deref().unwrap_or("missing")
                                                );
                                            }
                                        }
                                        used_model = Some(m);
                                        cascade.tier2_resolved += 1;
                                        resolved_verdicts.push(AtomicClaimVerdict {
                                            claim_id: item.claim_id,
                                            claim_text: item.claim_text,
                                            span_quote: item.span_quote,
                                            status: st,
                                            witness_source_id: cited_raw,
                                            reason,
                                            tier_resolved: Some(2),
                                        });
                                        continue;
                                    }
                                }
                            }
                        }
                        tier3_queue.push(item);
                    }
                } else {
                    tier3_queue = tier2_queue;
                }
            }

            // Tier 3 Frontier Cross-Family Failover for remaining claims
            if !tier3_queue.is_empty() {
                if let Some(reason) = unavailable_reason {
                    let (mut outcome, directive) = evaluate_atomic_claim_verdicts(
                        check_index,
                        &resolved_verdicts,
                        target_has_substantive_text,
                        min_supported_ratio,
                        fail_on_contradiction,
                        allow_labeled_estimates,
                    );
                    outcome.passed = false;
                    outcome.score = Some(0);
                    outcome.detail = reason;
                    outcome.cascade_summary = Some(cascade);
                    return Ok((used_model, outcome, directive, true));
                }

                let t3_items: Vec<serde_json::Value> = tier3_queue
                    .iter()
                    .map(|c| {
                        json!({
                            "claim_id": c.claim_id,
                            "claim_text": c.claim_text,
                            "span_quote": c.span_quote,
                            "witness_source_id": c.witness_source_id,
                        })
                    })
                    .collect();
                let mut t3_payload = json!({
                    "claims_to_verify": t3_items,
                    "allow_labeled_estimates": allow_labeled_estimates,
                    "authoritative_evidence": authoritative_evidence,
                });
                if let Some(rubric) = custom_rubric {
                    if let Some(obj) = t3_payload.as_object_mut() {
                        obj.insert("custom_rubric".to_string(), json!(rubric));
                    }
                }
                let t3_msgs = vec![
                    json!({ "role": "system", "content": ATOMIC_CLAIMS_SYS_PROMPT }),
                    json!({ "role": "user", "content": t3_payload.to_string() }),
                ];

                let mut t3_resolved = false;
                let mut last_err: Option<GatewayError> = None;
                for effective_routing_mode in &candidate_routing_modes {
                    let label = candidate_label(effective_routing_mode);
                    cascade.tier3_judge_attempts += 1;
                    if !cascade.fallback_judges_tried.contains(&label) {
                        cascade.fallback_judges_tried.push(label);
                    }
                    match self
                        .invoke_verifier_gateway(
                            workflow_id,
                            "atomic-verifier",
                            "atomic_claims_verifier",
                            &verifier_caps,
                            effective_routing_mode,
                            &t3_msgs,
                            base_max_tokens,
                            now,
                        )
                        .await
                    {
                        Ok((selected_model, clean)) => {
                            let parsed: RawAtomicClaimsResponse = match serde_json::from_str(&clean)
                            {
                                Ok(p) => p,
                                Err(e) => {
                                    last_err = Some(
                                        CoreError::VerificationFailed {
                                            reason: format!(
                                                "malformed atomic_claims verifier JSON: {e}"
                                            ),
                                        }
                                        .into(),
                                    );
                                    continue;
                                }
                            };
                            let mut t3_verdicts = validate_llm_atomic_claims(
                                parsed.claims,
                                effective_max_claims,
                                &authoritative_evidence,
                                target_output,
                                Some(3),
                            );
                            resolved_verdicts.append(&mut t3_verdicts);
                            used_model = Some(selected_model);
                            t3_resolved = true;
                            break;
                        }
                        Err(err) => {
                            if is_retryable_judge_error(&err)
                                || matches!(
                                    &err,
                                    GatewayError::Core(CoreError::VerificationFailed { .. })
                                )
                            {
                                last_err = Some(err);
                                continue;
                            }
                            return Err(err);
                        }
                    }
                }
                if !t3_resolved {
                    if enforce_cross_family && strict_cross_family {
                        let err_msg = last_err
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "all cross-family judges failed".to_string());
                        let (mut outcome, directive) = evaluate_atomic_claim_verdicts(
                            check_index,
                            &resolved_verdicts,
                            target_has_substantive_text,
                            min_supported_ratio,
                            fail_on_contradiction,
                            allow_labeled_estimates,
                        );
                        outcome.passed = false;
                        outcome.score = Some(0);
                        outcome.detail =
                            format!("no healthy cross-family judge available: {err_msg}");
                        outcome.cascade_summary = Some(cascade);
                        return Ok((used_model, outcome, directive, true));
                    }
                    return Err(last_err.unwrap_or_else(|| {
                        CoreError::VerificationFailed {
                            reason: "atomic_claims verifier LLM exhausted retry attempts"
                                .to_string(),
                        }
                        .into()
                    }));
                }
            }

            if total_claims > effective_max_claims {
                let omitted = total_claims - effective_max_claims;
                resolved_verdicts.push(AtomicClaimVerdict {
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
                    tier_resolved: Some(1),
                });
            }

            let (mut outcome, directive) = evaluate_atomic_claim_verdicts(
                check_index,
                &resolved_verdicts,
                target_has_substantive_text,
                min_supported_ratio,
                fail_on_contradiction,
                allow_labeled_estimates,
            );
            outcome.cascade_summary = Some(cascade);
            return Ok((used_model, outcome, directive, false));
        }

        // Unstructured prose path: Tier 3 cross-family failover (unless unavailable)
        if let Some(reason) = unavailable_reason {
            return Ok((
                None,
                VerificationCheckOutcome {
                    check_index,
                    kind: "atomic_claims".to_string(),
                    passed: false,
                    score: Some(0),
                    detail: reason,
                    claims: Vec::new(),
                    cascade_summary: Some(cascade),
                },
                None,
                true,
            ));
        }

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
            json!({ "role": "system", "content": ATOMIC_CLAIMS_SYS_PROMPT }),
            json!({ "role": "user", "content": user_payload.to_string() }),
        ];

        let mut last_err: Option<GatewayError> = None;
        for effective_routing_mode in &candidate_routing_modes {
            let label = candidate_label(effective_routing_mode);
            cascade.tier3_judge_attempts += 1;
            if !cascade.fallback_judges_tried.contains(&label) {
                cascade.fallback_judges_tried.push(label);
            }
            match self
                .invoke_verifier_gateway(
                    workflow_id,
                    "atomic-verifier",
                    "atomic_claims_verifier",
                    &verifier_caps,
                    effective_routing_mode,
                    &messages,
                    base_max_tokens,
                    now,
                )
                .await
            {
                Ok((selected_model, clean)) => {
                    let parsed: RawAtomicClaimsResponse = match serde_json::from_str(&clean) {
                        Ok(p) => p,
                        Err(e) => {
                            let reason = format!("malformed atomic_claims verifier JSON: {e}");
                            tracing::warn!(
                                judge_model = %selected_model,
                                error = %reason,
                                "atomic_claims candidate returned malformed JSON; trying next candidate"
                            );
                            last_err = Some(CoreError::VerificationFailed { reason }.into());
                            continue;
                        }
                    };
                    let verdicts = validate_llm_atomic_claims(
                        parsed.claims,
                        effective_max_claims,
                        &authoritative_evidence,
                        target_output,
                        Some(3),
                    );
                    let (mut outcome, directive) = evaluate_atomic_claim_verdicts(
                        check_index,
                        &verdicts,
                        target_has_substantive_text,
                        min_supported_ratio,
                        fail_on_contradiction,
                        allow_labeled_estimates,
                    );
                    outcome.cascade_summary = Some(cascade);
                    return Ok((Some(selected_model), outcome, directive, false));
                }
                Err(err) => {
                    if is_retryable_judge_error(&err)
                        || matches!(
                            &err,
                            GatewayError::Core(CoreError::VerificationFailed { .. })
                        )
                    {
                        tracing::warn!(
                            error = %err,
                            "atomic_claims candidate failed transiently; failing over to next cross-family candidate"
                        );
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }

        if enforce_cross_family && strict_cross_family {
            let err_msg = last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "all cross-family judges failed".to_string());
            return Ok((
                None,
                VerificationCheckOutcome {
                    check_index,
                    kind: "atomic_claims".to_string(),
                    passed: false,
                    score: Some(0),
                    detail: format!("no healthy cross-family judge available: {err_msg}"),
                    claims: Vec::new(),
                    cascade_summary: Some(cascade),
                },
                None,
                true,
            ));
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
    ) -> (Vec<EvidenceSourceSlice>, serde_json::Value) {
        let mut out = Vec::new();
        let mut slices = Vec::new();
        let mut used_bytes = 0usize;

        for (idx, item) in items.iter().enumerate() {
            if used_bytes >= max_total_bytes {
                break;
            }
            let remaining = max_total_bytes.saturating_sub(used_bytes);
            let source_id = format!("[SRC-{:02}]", idx + 1);
            let (entry, slice_text) = match item {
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
                    let text =
                        format!("{} {}", summary_json, blob_preview.as_deref().unwrap_or(""));
                    (
                        json!({
                            "source_id": source_id,
                            "kind": "upstream_summary",
                            "node_key": node_key,
                            "source_model_id": source_model_id,
                            "summary": summary_json,
                            "artifact_excerpt": blob_preview,
                        }),
                        text,
                    )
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
                    let mut text_parts = Vec::new();
                    collect_decoded_strings(value_preview, &mut text_parts);
                    text_parts.push(value_preview.to_string());
                    if let Some(ref b) = blob_preview {
                        text_parts.push(b.clone());
                    }
                    (
                        json!({
                            "source_id": source_id,
                            "kind": "blackboard_snippet",
                            "scope": format!("{scope_kind:?}:{scope_id}/{key}"),
                            "value_preview": value_preview,
                            "artifact_excerpt": blob_preview,
                        }),
                        text_parts.join(" "),
                    )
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
                    let text = format!(
                        "{} {} {}",
                        label,
                        content_hint.as_deref().unwrap_or(""),
                        blob_preview.as_deref().unwrap_or("")
                    );
                    (
                        json!({
                            "source_id": source_id,
                            "kind": "artifact_handle",
                            "label": label,
                            "uri": uri,
                            "content_hint": content_hint,
                            "artifact_excerpt": blob_preview,
                        }),
                        text,
                    )
                }
            };
            let entry_len = serde_json::to_vec(&entry).map(|b| b.len()).unwrap_or(0);
            used_bytes = used_bytes.saturating_add(entry_len);
            slices.push(EvidenceSourceSlice {
                source_id,
                content: slice_text,
            });
            out.push(entry);
        }

        (slices, serde_json::Value::Array(out))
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

const ATOMIC_CLAIMS_SYS_PROMPT: &str = concat!(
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

fn extract_pre_decomposed_claims(
    target_output: &serde_json::Value,
) -> Option<Vec<RawAtomicClaimItem>> {
    let arr = target_output.get("claims")?.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let mut items = Vec::with_capacity(arr.len());
    for (idx, val) in arr.iter().enumerate() {
        let obj = val.as_object()?;
        let claim_text = obj
            .get("claim_text")
            .or_else(|| obj.get("claim"))
            .and_then(|v| v.as_str())?
            .trim()
            .to_string();
        if claim_text.is_empty() {
            return None;
        }
        let claim_id = obj
            .get("claim_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("c{}", idx + 1));
        let span_quote = obj
            .get("span_quote")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let witness_source_id = obj
            .get("witness_source_id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        items.push(RawAtomicClaimItem {
            claim_id,
            claim_text,
            span_quote,
            status: ClaimEntailmentStatus::Unsupported,
            witness_source_id,
            reason: String::new(),
        });
    }
    Some(items)
}

fn validate_llm_atomic_claims(
    raw_claims: Vec<RawAtomicClaimItem>,
    effective_max_claims: usize,
    authoritative_evidence: &serde_json::Value,
    target_output: &serde_json::Value,
    tier_resolved: Option<u8>,
) -> Vec<AtomicClaimVerdict> {
    let valid_source_ids: HashSet<String> = authoritative_evidence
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
    let total_claims = raw_claims.len();
    let mut verdicts: Vec<AtomicClaimVerdict> = raw_claims
        .into_iter()
        .take(effective_max_claims)
        .map(|c| {
            let mut status = c.status;
            let mut reason = c.reason;
            if matches!(
                status,
                ClaimEntailmentStatus::Supported | ClaimEntailmentStatus::Contradicted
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
                        reason = format!("span_quote not found in target_output: {reason}");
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
                tier_resolved,
            }
        })
        .collect();
    if total_claims > effective_max_claims {
        let omitted = total_claims - effective_max_claims;
        verdicts.push(AtomicClaimVerdict {
            claim_id: "truncated".to_string(),
            claim_text: format!("{omitted} claim(s) exceeded max_claims={effective_max_claims}"),
            span_quote: None,
            status: ClaimEntailmentStatus::Unsupported,
            witness_source_id: None,
            reason: format!("fail-closed: {omitted} claim(s) truncated past max_claims cap"),
            tier_resolved,
        });
    }
    verdicts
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
    let cascade_summary = aggregate_cascade_summaries(&v.outcomes);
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
        cascade_summary,
        created_at: v.created_at,
    }
}
