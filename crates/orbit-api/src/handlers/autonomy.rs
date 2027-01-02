//! HTTP handlers for Feature 2 Phase F2.3: Earned Automation Gates,
//! Two-Stage Governance, Zero-Tolerance Auto-Demotion, and Policy-Guarded Scheduler.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use orbit_core::{
    authorize_action, evaluate_drift, evaluate_promotion_eligibility, should_trigger_audit_probe,
    wilson_lower_bound_95, ActionRiskClass, AgentId, AgentSpec, AgentStatus, AuthAction,
    AuthPrincipal, AutonomyGovernanceConfig, BudgetLimits, ContentDigest, CoreError, EventKind,
    EvidenceOutcomeSample, ExecutionMode, IdempotencyKey, PromotionRequestId, ScheduleId, TaskId,
    TrustTier, WorkflowId,
};
use orbit_protocol::{
    CardAutonomyStatusResponse, CreateCardScheduleRequest, CreatePromotionRequest,
    DecidePromotionRequest, EvaluateDriftRequest, EvaluateDriftResponse, ListCardSchedulesResponse,
    ListPromotionsResponse, ListTrustAuditLogResponse, RiskAutonomySummaryDto,
    TriggerCardScheduleResponse, TrustPromotionRequestDto, TrustTierAuditDto,
    WorkerCardScheduleDto,
};
use orbit_state::{
    ApplyTrustDemotionParams, CreateCardScheduleParams, CreateTrustPromotionParams,
    RecordEventParams, StateError, StoredActionOutcomeEvidence, StoredTrustPromotionRequest,
    StoredTrustTierAudit, StoredWorkerCardSchedule,
};
use serde::Deserialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::*;

#[derive(Debug, Default, Deserialize)]
pub struct CardAutonomyQuery {
    pub statistical_governance: Option<bool>,
    pub min_baseline: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListPromotionsQuery {
    pub status: Option<String>,
    pub limit: Option<u32>,
}

fn parse_req_id(raw: &str, rid: Option<Uuid>) -> Result<PromotionRequestId, ApiError> {
    let u = Uuid::parse_str(raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid promotion request_id '{raw}'"),
            }),
            rid,
        )
    })?;
    Ok(PromotionRequestId::from_uuid(u))
}

fn parse_schedule_id(raw: &str, rid: Option<Uuid>) -> Result<ScheduleId, ApiError> {
    let u = Uuid::parse_str(raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid schedule_id '{raw}'"),
            }),
            rid,
        )
    })?;
    Ok(ScheduleId::from_uuid(u))
}

fn resolve_outcome_risk_class(
    row: &StoredActionOutcomeEvidence,
    action_risk_map: &std::collections::BTreeMap<String, ActionRiskClass>,
) -> ActionRiskClass {
    if let Some(mapped) = action_risk_map.get(&row.action_class) {
        return *mapped;
    }
    let ac = row.action_class.to_ascii_lowercase();
    if ac.contains("read") || ac == "list" || ac == "search" {
        return ActionRiskClass::ReadOnly;
    }
    match row.reversibility_class {
        orbit_core::EffectReversibilityClass::LocalWorkspace => ActionRiskClass::ReversibleNarrow,
        orbit_core::EffectReversibilityClass::CompensatableSaga => ActionRiskClass::ReversibleWide,
        orbit_core::EffectReversibilityClass::IrreversibleExternal => {
            ActionRiskClass::IrreversibleNarrow
        }
    }
}

/// CodeRabbit #25: Filter outcomes to the requested `action_risk_class` so high-volume
/// ReadOnly passes never inflate Wilson LCB / eligibility for higher-risk actions.
fn evidence_to_samples_for_risk(
    rows: &[StoredActionOutcomeEvidence],
    action_risk_map: &std::collections::BTreeMap<String, ActionRiskClass>,
    target_risk: ActionRiskClass,
) -> Vec<EvidenceOutcomeSample> {
    rows.iter()
        .filter(|r| resolve_outcome_risk_class(r, action_risk_map) == target_risk)
        .map(|r| {
            let v = r.verification_status.to_ascii_lowercase();
            let c = r.conflict_status.to_ascii_lowercase();
            let security_or_tamper_fault = v.contains("tamper")
                || v.contains("security")
                || v.contains("taint")
                || c.contains("tamper")
                || c.contains("quarantine");
            let passed = (v == "passed" || v == "verified" || v == "ok" || v == "clean")
                && !security_or_tamper_fault;
            let human_overridden = r
                .human_override
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            EvidenceOutcomeSample {
                passed,
                security_or_tamper_fault,
                human_overridden,
                recorded_at: r.recorded_at,
            }
        })
        .collect()
}

fn stored_promo_to_dto(p: StoredTrustPromotionRequest) -> TrustPromotionRequestDto {
    TrustPromotionRequestDto {
        request_id: p.request_id,
        card_id: p.card_id,
        card_digest: p.card_digest,
        action_risk_class: p.action_risk_class,
        from_tier: p.from_tier,
        to_tier: p.to_tier,
        stage: p.stage,
        eligibility_snapshot: p.eligibility_snapshot,
        status: p.status,
        requested_by: p.requested_by,
        reviewed_by: p.reviewed_by,
        review_note: p.review_note,
        created_at: p.created_at,
        reviewed_at: p.reviewed_at,
    }
}

fn stored_audit_to_dto(a: StoredTrustTierAudit) -> TrustTierAuditDto {
    TrustTierAuditDto {
        audit_id: a.audit_id,
        card_digest: a.card_digest,
        action_risk_class: a.action_risk_class,
        from_tier: a.from_tier,
        to_tier: a.to_tier,
        trigger_kind: a.trigger_kind,
        actor: a.actor,
        reason: a.reason,
        evidence_window_reset_at: a.evidence_window_reset_at,
        created_at: a.created_at,
    }
}

fn stored_sched_to_dto(s: StoredWorkerCardSchedule) -> WorkerCardScheduleDto {
    WorkerCardScheduleDto {
        schedule_id: s.schedule_id,
        card_id: s.card_id,
        pinned_card_digest: s.pinned_card_digest,
        action_risk_class: s.action_risk_class,
        interval_seconds: s.interval_seconds,
        input: s.input_json,
        enabled: s.enabled,
        audit_probe_bps: s.audit_probe_bps,
        run_seq: s.run_seq,
        last_run_at: s.last_run_at,
        next_run_at: s.next_run_at,
        created_by: s.created_by,
        created_at: s.created_at,
    }
}

/// `GET /v1/worker-cards/{card_id}/autonomy`
pub async fn get_card_autonomy(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
    Query(query): Query<CardAutonomyQuery>,
) -> Result<(StatusCode, Json<CardAutonomyStatusResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: card_id.to_string(),
                }),
                rid,
            )
        })?;

    let cfg = AutonomyGovernanceConfig {
        statistical_governance_enabled: query.statistical_governance.unwrap_or(false),
        min_baseline_evidence_count: query.min_baseline.unwrap_or(30),
        ..AutonomyGovernanceConfig::default()
    };

    let mut by_risk = Vec::with_capacity(ActionRiskClass::ALL.len());
    for risk in ActionRiskClass::ALL {
        let trust_tier = card
            .trust_states
            .get(&risk)
            .copied()
            .unwrap_or(TrustTier::Manual);
        let reset_at = state
            .store
            .get_worker_card_trust_window_reset(&principal.tenant_id, &card.card_digest, risk)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        let outcomes = state
            .store
            .list_card_action_outcomes_since(&principal.tenant_id, &card.card_digest, reset_at, 500)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        let samples = evidence_to_samples_for_risk(
            &outcomes,
            &card.compiled_policy.action_risk_classes,
            risk,
        );
        let sample_count = samples.len() as u64;
        let success_count = samples
            .iter()
            .filter(|s| s.passed && !s.human_overridden && !s.security_or_tamper_fault)
            .count() as u64;
        let lcb = wilson_lower_bound_95(success_count, sample_count);
        let drift = evaluate_drift(&samples, &cfg);
        by_risk.push(RiskAutonomySummaryDto {
            action_risk_class: risk,
            trust_tier,
            max_allowed_trust_tier: risk.max_allowed_trust_tier(),
            evidence_window_reset_at: reset_at,
            sample_count,
            success_count,
            wilson_lcb_95: lcb,
            drift,
        });
    }

    let stage = if cfg.statistical_governance_enabled {
        "stage_b_statistical".to_string()
    } else {
        "stage_a_baseline".to_string()
    };
    Ok((
        StatusCode::OK,
        Json(CardAutonomyStatusResponse {
            card_id,
            card_digest: card.card_digest,
            stage,
            statistical_governance_enabled: cfg.statistical_governance_enabled,
            min_baseline_evidence_count: cfg.min_baseline_evidence_count,
            by_risk,
        }),
    ))
}

/// `POST /v1/worker-cards/{card_id}/promotions`
pub async fn create_promotion_request(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
    Json(req): Json<CreatePromotionRequest>,
) -> Result<(StatusCode, Json<TrustPromotionRequestDto>), ApiError> {
    let rid = req_id(&headers);
    if is_worker_token_caller(&headers) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::AutonomyHumanApprovalRequired {
                reason: "orb_wt_ worker tokens cannot request trust promotions".to_string(),
            }),
            rid,
        ));
    }
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: card_id.to_string(),
                }),
                rid,
            )
        })?;

    let current_tier = card
        .trust_states
        .get(&req.action_risk_class)
        .copied()
        .unwrap_or(TrustTier::Manual);
    let reset_at = state
        .store
        .get_worker_card_trust_window_reset(
            &principal.tenant_id,
            &card.card_digest,
            req.action_risk_class,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let outcomes = state
        .store
        .list_card_action_outcomes_since(&principal.tenant_id, &card.card_digest, reset_at, 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let samples = evidence_to_samples_for_risk(
        &outcomes,
        &card.compiled_policy.action_risk_classes,
        req.action_risk_class,
    );

    let cfg = AutonomyGovernanceConfig {
        statistical_governance_enabled: req.statistical_governance_enabled,
        min_baseline_evidence_count: req.min_baseline_evidence_count.unwrap_or(30),
        ..AutonomyGovernanceConfig::default()
    };

    let eligibility = evaluate_promotion_eligibility(
        card.status.as_str(),
        card.schedule_eligible,
        current_tier,
        req.target_tier,
        req.action_risk_class,
        &samples,
        &cfg,
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    if !eligibility.eligible {
        if cfg.statistical_governance_enabled
            && (samples.len() as u64) < cfg.min_baseline_evidence_count
            && req.target_tier != TrustTier::Manual
        {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::AutonomyBaselineInsufficient {
                    have: samples.len() as u64,
                    required: cfg.min_baseline_evidence_count,
                }),
                rid,
            ));
        }
        return Err(ApiError::from_state(
            StateError::Core(CoreError::AutonomyPromotionIneligible {
                reason: eligibility.blocking_reasons.join("; "),
            }),
            rid,
        ));
    }

    let now = OffsetDateTime::now_utc();
    let stored = state
        .store
        .create_trust_promotion_request_atomic(CreateTrustPromotionParams {
            request_id: PromotionRequestId::from_uuid(Uuid::new_v4()),
            tenant_id: principal.tenant_id.clone(),
            card_id,
            card_digest: card.card_digest,
            action_risk_class: req.action_risk_class,
            from_tier: current_tier,
            to_tier: req.target_tier,
            stage: eligibility.stage.clone(),
            eligibility_snapshot: serde_json::to_value(&eligibility)
                .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?,
            requested_by: principal.subject,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(stored_promo_to_dto(stored))))
}

/// `GET /v1/autonomy/promotions`
pub async fn list_promotions(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ListPromotionsQuery>,
) -> Result<(StatusCode, Json<ListPromotionsResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let rows = state
        .store
        .list_trust_promotion_requests(
            &principal.tenant_id,
            query.status.as_deref(),
            query.limit.unwrap_or(100),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((
        StatusCode::OK,
        Json(ListPromotionsResponse {
            promotions: rows.into_iter().map(stored_promo_to_dto).collect(),
        }),
    ))
}

/// `POST /v1/autonomy/promotions/{request_id}/decide`
pub async fn decide_promotion(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_req_id): Path<String>,
    Json(req): Json<DecidePromotionRequest>,
) -> Result<(StatusCode, Json<TrustPromotionRequestDto>), ApiError> {
    let rid = req_id(&headers);
    if is_worker_token_caller(&headers) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::AutonomyHumanApprovalRequired {
                reason: "orb_wt_ worker tokens cannot approve trust promotions".to_string(),
            }),
            rid,
        ));
    }
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let request_id = parse_req_id(&raw_req_id, rid)?;
    let now = OffsetDateTime::now_utc();
    let decided = state
        .store
        .decide_trust_promotion_atomic(
            &principal.tenant_id,
            request_id,
            req.approve,
            &principal.subject,
            &req.note,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::OK, Json(stored_promo_to_dto(decided))))
}

/// `POST /v1/worker-cards/{card_id}/evaluate-drift`
pub async fn evaluate_card_drift(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
    Json(req): Json<EvaluateDriftRequest>,
) -> Result<(StatusCode, Json<EvaluateDriftResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: card_id.to_string(),
                }),
                rid,
            )
        })?;
    let risk = req
        .action_risk_class
        .unwrap_or(ActionRiskClass::ReversibleNarrow);
    let current_tier = card
        .trust_states
        .get(&risk)
        .copied()
        .unwrap_or(TrustTier::Manual);
    let reset_at = state
        .store
        .get_worker_card_trust_window_reset(&principal.tenant_id, &card.card_digest, risk)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let outcomes = state
        .store
        .list_card_action_outcomes_since(&principal.tenant_id, &card.card_digest, reset_at, 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut samples =
        evidence_to_samples_for_risk(&outcomes, &card.compiled_policy.action_risk_classes, risk);
    let now = OffsetDateTime::now_utc();
    if let Some(ref reason) = req.inject_security_fault_reason {
        if !reason.trim().is_empty() {
            samples.push(EvidenceOutcomeSample {
                passed: false,
                security_or_tamper_fault: true,
                human_overridden: false,
                recorded_at: now,
            });
        }
    }
    let cfg = req.governance_config.unwrap_or_default();
    let drift = evaluate_drift(&samples, &cfg);

    if drift.drifted {
        // CodeRabbit #26: Never downgrade an already-Quarantined card back to Manual on ordinary drift.
        let target_tier = if drift.zero_tolerance_fault || current_tier == TrustTier::Quarantined {
            TrustTier::Quarantined
        } else {
            TrustTier::Manual
        };
        let trigger_kind = if drift.zero_tolerance_fault {
            "zero_tolerance_fault"
        } else {
            "cusum_drift"
        };
        let reason = req
            .inject_security_fault_reason
            .clone()
            .or_else(|| drift.reason.clone())
            .unwrap_or_else(|| "autonomy drift detected".to_string());
        let audit = state
            .store
            .apply_trust_demotion_atomic(ApplyTrustDemotionParams {
                tenant_id: principal.tenant_id.clone(),
                card_digest: card.card_digest.clone(),
                action_risk_class: risk,
                from_tier: current_tier,
                to_tier: target_tier,
                trigger_kind: trigger_kind.to_string(),
                actor: principal.subject,
                reason: reason.clone(),
                now,
            })
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        let _ = state
            .store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::AutonomyDriftDetected,
                detail: serde_json::json!({
                    "card_id": card_id,
                    "card_digest": card.card_digest,
                    "action_risk_class": risk.as_str(),
                    "zero_tolerance_fault": drift.zero_tolerance_fault,
                    "cusum_score": drift.cusum_score,
                    "reason": reason,
                }),
            })
            .await;
        return Ok((
            StatusCode::OK,
            Json(EvaluateDriftResponse {
                card_id,
                card_digest: card.card_digest,
                action_risk_class: risk,
                drift,
                demoted: true,
                new_trust_tier: target_tier,
                evidence_window_reset_at: audit.evidence_window_reset_at,
            }),
        ));
    }

    Ok((
        StatusCode::OK,
        Json(EvaluateDriftResponse {
            card_id,
            card_digest: card.card_digest,
            action_risk_class: risk,
            drift,
            demoted: false,
            new_trust_tier: current_tier,
            evidence_window_reset_at: reset_at,
        }),
    ))
}

/// `GET /v1/worker-cards/{card_id}/audit-log`
pub async fn list_card_audit_log(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_card_id): Path<String>,
) -> Result<(StatusCode, Json<ListTrustAuditLogResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card_id = parse_worker_card_id(&raw_card_id, rid)?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: card_id.to_string(),
                }),
                rid,
            )
        })?;
    let rows = state
        .store
        .list_trust_tier_audit_log(&principal.tenant_id, &card.card_digest, 100)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((
        StatusCode::OK,
        Json(ListTrustAuditLogResponse {
            entries: rows.into_iter().map(stored_audit_to_dto).collect(),
        }),
    ))
}

/// `POST /v1/schedules`
pub async fn create_card_schedule(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateCardScheduleRequest>,
) -> Result<(StatusCode, Json<WorkerCardScheduleDto>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, req.card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: req.card_id.to_string(),
                }),
                rid,
            )
        })?;
    if !card.schedule_eligible || req.action_risk_class == ActionRiskClass::IrreversibleWide {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::AutonomyHardCapViolation {
                reason: format!(
                    "card '{}' risk '{}' is not eligible for scheduling",
                    card.slug,
                    req.action_risk_class.as_str()
                ),
            }),
            rid,
        ));
    }
    let now = OffsetDateTime::now_utc();
    let created = state
        .store
        .create_worker_card_schedule_atomic(CreateCardScheduleParams {
            schedule_id: ScheduleId::from_uuid(Uuid::new_v4()),
            tenant_id: principal.tenant_id.clone(),
            card_id: req.card_id,
            pinned_card_digest: card.card_digest,
            action_risk_class: req.action_risk_class,
            interval_seconds: req.interval_seconds.max(1),
            input_json: req.input,
            audit_probe_bps: req.audit_probe_bps.clamp(500, 1_000),
            created_by: principal.subject,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(stored_sched_to_dto(created))))
}

/// `GET /v1/schedules`
pub async fn list_card_schedules(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<ListCardSchedulesResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let rows = state
        .store
        .list_worker_card_schedules(&principal.tenant_id, 100)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((
        StatusCode::OK,
        Json(ListCardSchedulesResponse {
            schedules: rows.into_iter().map(stored_sched_to_dto).collect(),
        }),
    ))
}

/// `POST /v1/schedules/{schedule_id}/trigger`
pub async fn trigger_card_schedule(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_sched_id): Path<String>,
) -> Result<(StatusCode, Json<TriggerCardScheduleResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(reason) = state.ops.drain_mode_reason() {
        return Err(ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiErrorResponse::new("PLATFORM_DRAIN_MODE", reason, true, rid),
        });
    }
    let schedule_id = parse_schedule_id(&raw_sched_id, rid)?;
    let sched = state
        .store
        .get_worker_card_schedule(&principal.tenant_id, schedule_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ScheduleNotFound {
                    schedule_id: schedule_id.to_string(),
                }),
                rid,
            )
        })?;
    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, sched.card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: sched.card_id.to_string(),
                }),
                rid,
            )
        })?;
    // HIGH-5 + MED-3: Validate card/schedule policy FIRST, advance run_seq atomically SECOND,
    // compute deterministic audit probe from the COMMITTED run_seq, then dispatch a real queued task.
    let current_tier = card
        .trust_states
        .get(&sched.action_risk_class)
        .copied()
        .unwrap_or(TrustTier::Manual);
    let now = OffsetDateTime::now_utc();
    let blocked: Option<(StatusCode, String, String)> = if card.status.as_str() != "active" {
        Some((
            StatusCode::FORBIDDEN,
            "WORKER_CARD_REVOKED".to_string(),
            format!(
                "worker card status is '{}', expected 'active'",
                card.status.as_str()
            ),
        ))
    } else if card.card_digest != sched.pinned_card_digest {
        Some((
            StatusCode::CONFLICT,
            "SCHEDULE_CARD_DIGEST_DRIFTED".to_string(),
            format!(
                "pinned card digest '{}' != active card digest '{}'",
                sched.pinned_card_digest, card.card_digest
            ),
        ))
    } else if !card.schedule_eligible
        || sched.action_risk_class == ActionRiskClass::IrreversibleWide
    {
        Some((
            StatusCode::FORBIDDEN,
            "AUTONOMY_HARD_CAP_VIOLATION".to_string(),
            format!(
                "risk '{}' (schedule_eligible={}) is not allowed for unattended scheduling",
                sched.action_risk_class.as_str(),
                card.schedule_eligible
            ),
        ))
    } else if current_tier != TrustTier::Scheduled {
        Some((
            StatusCode::FORBIDDEN,
            "SCHEDULE_TRUST_TIER_INSUFFICIENT".to_string(),
            format!(
                "current trust tier is '{}', expected 'scheduled'",
                current_tier.as_str()
            ),
        ))
    } else {
        None
    };

    if let Some((status, error_code, reason)) = blocked {
        let _ = state
            .store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::CardScheduleBlocked,
                detail: serde_json::json!({
                    "schedule_id": schedule_id,
                    "error_code": error_code,
                    "reason": reason,
                }),
            })
            .await;
        return Ok((
            status,
            Json(TriggerCardScheduleResponse {
                schedule_id,
                dispatched: false,
                audit_probe: false,
                run_seq: sched.run_seq,
                task_id: None,
                blocked_code: Some(error_code),
                blocked_reason: Some(reason),
            }),
        ));
    }

    // CodeRabbit #27: Enforce zero-tolerance fault auto-demotion before honoring Scheduled trust.
    let reset_at = state
        .store
        .get_worker_card_trust_window_reset(
            &principal.tenant_id,
            &card.card_digest,
            sched.action_risk_class,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let recent_outcomes = state
        .store
        .list_card_action_outcomes_since(&principal.tenant_id, &card.card_digest, reset_at, 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let recent_samples = evidence_to_samples_for_risk(
        &recent_outcomes,
        &card.compiled_policy.action_risk_classes,
        sched.action_risk_class,
    );
    let recent_drift = evaluate_drift(&recent_samples, &AutonomyGovernanceConfig::default());
    if recent_drift.zero_tolerance_fault {
        state
            .store
            .apply_trust_demotion_atomic(ApplyTrustDemotionParams {
                tenant_id: principal.tenant_id.clone(),
                card_digest: card.card_digest.clone(),
                action_risk_class: sched.action_risk_class,
                from_tier: current_tier,
                to_tier: TrustTier::Quarantined,
                trigger_kind: "zero_tolerance_fault".to_string(),
                actor: "orbit-scheduler-guard".to_string(),
                reason: recent_drift
                    .reason
                    .clone()
                    .unwrap_or_else(|| "zero-tolerance fault detected before dispatch".to_string()),
                now,
            })
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        return Ok((
            StatusCode::FORBIDDEN,
            Json(TriggerCardScheduleResponse {
                schedule_id,
                dispatched: false,
                audit_probe: false,
                run_seq: sched.run_seq,
                task_id: None,
                blocked_code: Some("SCHEDULE_TRUST_TIER_INSUFFICIENT".to_string()),
                blocked_reason: Some(
                    "zero-tolerance security fault auto-demoted card to quarantined".to_string(),
                ),
            }),
        ));
    }

    // MED-3: Atomically commit run_seq BEFORE evaluating deterministic audit probe so
    // concurrent triggers never share the same run_seq bucket.
    let adv = state
        .store
        .advance_worker_card_schedule_atomic(&principal.tenant_id, schedule_id, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let audit_probe = should_trigger_audit_probe(
        &card.card_digest,
        schedule_id,
        adv.run_seq,
        sched.audit_probe_bps,
    );

    // HIGH-5: Dispatch a real queued task bound to the pinned Worker Card.
    // The reusable agent ceiling carries the long-lived card expiry while each dispatched
    // task gets a tight 1-day capability grant so `task_expiry <= ceiling_expiry` (INV-06).
    let card_caps = card
        .compiled_policy
        .build_capability_set("schedule-dispatch", now + time::Duration::days(1))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let agent_ceiling_caps = card
        .compiled_policy
        .to_capability_set(now)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let agent_digest = orbit_core::sha256_hex(
        format!("orbit-sched:{}:{}", principal.tenant_id, card.card_digest).as_bytes(),
    );
    let mut agent_bytes = [0u8; 16];
    let raw_bytes = hex::decode(&agent_digest[..32]).unwrap_or_else(|_| vec![0u8; 16]);
    agent_bytes.copy_from_slice(&raw_bytes[..16]);
    let sched_agent_id = AgentId::from_uuid(Uuid::from_bytes(agent_bytes));
    let sched_budget = BudgetLimits {
        cost_nano_usd: Some(card.compiled_policy.budget_cap_nano_usd),
        model_calls: Some(u64::from(card.compiled_policy.max_steps)),
        tool_calls: Some(u64::from(card.compiled_policy.max_steps)),
        ..BudgetLimits::default()
    };
    if state
        .store
        .get_agent(sched_agent_id, "1.0.0")
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .is_none()
    {
        if let Err(e) = state
            .store
            .register_agent(&AgentSpec {
                agent_id: sched_agent_id,
                name: format!("sched-{}", card.slug),
                version: "1.0.0".to_string(),
                runtime: "python".to_string(),
                entrypoint: format!("{}.py", card.slug),
                capability_ceiling: agent_ceiling_caps,
                default_budget: sched_budget.clone(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: now,
            })
            .await
        {
            if state
                .store
                .get_agent(sched_agent_id, "1.0.0")
                .await
                .map_err(|se| ApiError::from_state(se, rid))?
                .is_none()
            {
                return Err(ApiError::from_state(e, rid));
            }
        }
        state
            .store
            .set_agent_tenant(sched_agent_id, "1.0.0", &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }
    let wf_id = WorkflowId::from_uuid(schedule_id.as_uuid());
    state
        .store
        .ensure_workflow_for_tenant(wf_id, &principal.tenant_id, &sched_budget, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let idem_raw = format!("sched-{}-{}", schedule_id.as_uuid().simple(), adv.run_seq);
    let req_digest = ContentDigest::new(orbit_core::sha256_hex(idem_raw.as_bytes()))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let idempotency_key = IdempotencyKey::new(idem_raw)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    state
        .store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id: sched_agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key,
            request_digest: req_digest,
            input_json: sched.input_json.clone(),
            requested_caps: card_caps,
            budget_limits: sched_budget,
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    // CodeRabbit #28 + #29: NEVER swallow ownership or card-binding errors, and admit Created -> Queued
    // strictly AFTER the binding event succeeds and BEFORE notify_work().
    state
        .store
        .set_task_tenant(task_id, &principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .record_event(RecordEventParams {
            ts: now,
            workflow_id: wf_id,
            task_id: Some(task_id),
            attempt_epoch: Some(orbit_core::AttemptEpoch::new(0)),
            execution_mode: ExecutionMode::Live,
            kind: EventKind::WorkerCardCompiledToTask,
            detail: serde_json::json!({
                "card_id": card.card_id,
                "card_digest": card.card_digest,
                "version_seq": card.version_seq,
                "max_steps": card.compiled_policy.max_steps,
                "sandbox_enforcement_policy": card.compiled_policy.sandbox_policy,
                "schedule_id": schedule_id,
                "run_seq": adv.run_seq,
                "audit_probe": audit_probe,
            }),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .record_event(RecordEventParams {
            ts: now,
            workflow_id: wf_id,
            task_id: Some(task_id),
            attempt_epoch: Some(orbit_core::AttemptEpoch::new(0)),
            execution_mode: ExecutionMode::Live,
            kind: if audit_probe {
                EventKind::ScheduledAuditProbeTriggered
            } else {
                EventKind::CardScheduleDispatched
            },
            detail: serde_json::json!({
                "schedule_id": schedule_id,
                "run_seq": adv.run_seq,
                "task_id": task_id,
                "audit_probe": audit_probe,
            }),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state.supervisor.notify_work();

    Ok((
        StatusCode::OK,
        Json(TriggerCardScheduleResponse {
            schedule_id,
            dispatched: true,
            audit_probe,
            run_seq: adv.run_seq,
            task_id: Some(task_id),
            blocked_code: None,
            blocked_reason: None,
        }),
    ))
}
