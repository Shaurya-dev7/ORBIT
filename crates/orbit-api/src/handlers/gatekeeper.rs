//! HTTP handlers for Feature 2 Phase F2.2: 3-plane role separation,
//! evidence-only cross-family verifier attestations, and Zero-LLM Gatekeeper.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use orbit_core::{
    authorize_action, decode_receipt_payload_unverified, derive_gatekeeper_release_token,
    evaluate_gatekeeper_policy, extract_model_family, sha256_hex, validate_verifier_separation,
    verify_receipt_offline, AttestationId, AuthAction, AuthPrincipal, ContentDigest, CoreError,
    EventKind, ExecutionMode, GatekeeperPolicyInput, GatekeeperVerdict, ReceiptVerificationStatus,
    ReleaseTokenId, ReleaseTokenRequestScope, TaintState, TaskId, TrustTier, VerifierAttestation,
    VerifierDecision, VerifierEvidenceInput, WorkflowId,
};
use orbit_protocol::{
    GatekeeperEvaluateRequest, GatekeeperEvaluateResponse, GatekeeperTokenAuditDto,
    ListGatekeeperTokensResponse, ListVerifierAttestationsResponse,
    RecordVerifierAttestationRequest, VerifierAttestationDto,
};
use orbit_state::{
    IssueGatekeeperTokenParams, RecordEventParams, RecordVerifierAttestationParams, StateError,
    StoredGatekeeperToken, StoredVerifierAttestation,
};
use serde::Deserialize;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::*;

#[derive(Debug, Default, Deserialize)]
pub struct ListGatekeeperTokensQuery {
    pub task_id: Option<String>,
    pub limit: Option<u32>,
}

fn stored_att_to_dto(s: StoredVerifierAttestation) -> VerifierAttestationDto {
    VerifierAttestationDto {
        attestation: s.attestation,
        evidence_summary: s.evidence_summary,
        created_by: s.created_by,
    }
}

fn stored_tok_to_dto(t: StoredGatekeeperToken) -> GatekeeperTokenAuditDto {
    GatekeeperTokenAuditDto {
        release_token_id: t.release_token_id,
        task_id: t.task_id,
        attempt_epoch: t.attempt_epoch,
        card_digest: t.card_digest,
        tool_id: t.tool_id,
        action_class: t.action_class,
        target_digest: t.target_digest,
        action_risk_class: t.action_risk_class,
        approved_via: t.approved_via,
        approved_by: t.approved_by,
        issued_at: t.issued_at,
        expires_at: t.expires_at,
        consumed_at: t.consumed_at,
        consumed_by_effect_id: t.consumed_by_effect_id,
    }
}

async fn find_task_card_binding(
    state: &AppState,
    tenant_id: &orbit_core::TenantId,
    task_id: TaskId,
) -> Result<Option<(orbit_state::StoredWorkerCard, ContentDigest, bool)>, StateError> {
    let events = state.store.list_events_for_task(task_id).await?;
    let Some(ev) = events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::WorkerCardCompiledToTask)
    else {
        return Ok(None);
    };
    let detail: serde_json::Value = serde_json::from_str(&ev.detail_json)?;
    let Some(card_id_str) = detail.get("card_id").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    let Ok(u) = Uuid::parse_str(card_id_str) else {
        return Ok(None);
    };
    let bound_digest = detail
        .get("card_digest")
        .and_then(|v| v.as_str())
        .and_then(|s| ContentDigest::new(s.to_string()).ok());
    let audit_probe = detail
        .get("audit_probe")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let Some(card) = state
        .store
        .get_worker_card_by_id(tenant_id, orbit_core::WorkerCardId::from_uuid(u))
        .await?
    else {
        return Ok(None);
    };
    let digest = bound_digest.unwrap_or_else(|| card.card_digest.clone());
    Ok(Some((card, digest, audit_probe)))
}

async fn verify_stored_receipt_offline(
    state: &AppState,
    tenant_id: &orbit_core::TenantId,
    receipt: &orbit_state::StoredRunReceipt,
    _now: OffsetDateTime,
) -> Result<ReceiptVerificationStatus, StateError> {
    let keyring = state.store.list_receipt_signing_keys(tenant_id).await?;
    // MED-1: Always reject receipts signed by revoked keys inside Gatekeeper.
    let res = verify_receipt_offline(&receipt.envelope, &keyring, None, true);
    Ok(res.status)
}

/// `POST /v1/tasks/{task_id}/verifier-attestations`
pub async fn record_verifier_attestation(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_task_id): Path<String>,
    Json(req): Json<RecordVerifierAttestationRequest>,
) -> Result<(StatusCode, Json<VerifierAttestationDto>), ApiError> {
    let rid = req_id(&headers);
    if is_worker_token_caller(&headers) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkerSelfAttestationForbidden {
                reason: "orb_wt_ worker tokens cannot submit verifier attestations".to_string(),
            }),
            rid,
        ));
    }
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let task_id = parse_task_id_param(&raw_task_id, rid)?;
    // CodeRabbit #32: Enforce BOTH tenant and project scope via shared require_task_access.
    require_task_access(&state, &principal, task_id, AuthAction::SubmitTask, rid).await?;

    let task = state
        .store
        .get_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;
    // CodeRabbit #31 (INV-02): Fence attestation writes against stale task epoch.
    if req.attempt_epoch < task.record.attempt_epoch {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::StaleEpoch {
                expected: task.record.attempt_epoch,
                presented: req.attempt_epoch,
            }),
            rid,
        ));
    }

    let (card, _, _) = find_task_card_binding(&state, &principal.tenant_id, task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::GatekeeperDenied {
                    reason: format!("task {task_id} is not bound to a worker card"),
                }),
                rid,
            )
        })?;

    validate_verifier_separation(&card.model_pin, &req.verifier_model_family, false)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    // HIGH-2: `deterministic_only` must never be accepted as a blank bypass without real check outcomes.
    if extract_model_family(&req.verifier_model_family) == "deterministic_only" {
        if req.deterministic_checks.is_empty() {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::GatekeeperDenied {
                    reason: "verifier_model_family='deterministic_only' requires non-empty deterministic_checks".to_string(),
                }),
                rid,
            ));
        }
        if req.verdict == VerifierDecision::Pass
            && req.deterministic_checks.iter().any(|c| !c.passed)
        {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::GatekeeperDenied {
                    reason: "verifier_model_family='deterministic_only' cannot attest pass when deterministic_checks failed".to_string(),
                }),
                rid,
            ));
        }
    }

    let receipt = state
        .store
        .get_run_receipt(&principal.tenant_id, req.receipt_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ReceiptNotFound {
                    receipt_id: req.receipt_id.to_string(),
                }),
                rid,
            )
        })?;

    let now = OffsetDateTime::now_utc();
    let rec_status = verify_stored_receipt_offline(&state, &principal.tenant_id, &receipt, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if !matches!(
        rec_status,
        ReceiptVerificationStatus::Verified | ReceiptVerificationStatus::VerifiedHistoricalKey
    ) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::ReceiptVerificationFailed {
                reason: format!("receipt signature verification failed: {rec_status:?}"),
            }),
            rid,
        ));
    }

    let fallback_digest = ContentDigest::new(sha256_hex(b"empty")).expect("sha256");
    let decoded_payload = decode_receipt_payload_unverified(&receipt.envelope).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::ReceiptVerificationFailed {
                reason: format!("failed to decode verified receipt payload: {e}"),
            }),
            rid,
        )
    })?;
    // CodeRabbit #30: Bind receipt tenant, task, and attempt epoch strictly to the attestation path.
    if decoded_payload.worker.tenant_id != principal.tenant_id
        || decoded_payload.worker.task_id != task_id
        || decoded_payload.worker.attempt_epoch != req.attempt_epoch
    {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::ReceiptVerificationFailed {
                reason: "receipt tenant/task/epoch does not match attestation target".to_string(),
            }),
            rid,
        ));
    }
    let evidence = VerifierEvidenceInput {
        receipt_id: req.receipt_id,
        card_digest: card.card_digest.clone(),
        context_bundle_sha256: req
            .context_bundle_sha256
            .clone()
            .unwrap_or_else(|| fallback_digest.clone()),
        diff_sha256: req.diff_sha256.clone(),
        tool_calls_merkle_root: decoded_payload.tool_calls_merkle_root,
        deterministic_checks: req.deterministic_checks.clone(),
        taint_state: task.taint_state,
    };
    let evidence_sha256 = evidence.compute_evidence_digest();

    let att = VerifierAttestation {
        attestation_id: AttestationId::from_uuid(Uuid::new_v4()),
        tenant_id: principal.tenant_id.clone(),
        task_id,
        attempt_epoch: req.attempt_epoch,
        receipt_id: req.receipt_id,
        card_digest: card.card_digest,
        worker_model_pin: card.model_pin,
        verifier_model_family: req.verifier_model_family,
        verdict: req.verdict,
        evidence_sha256,
        rationale_codes: req.rationale_codes,
        created_at: now,
    };

    let stored = state
        .store
        .record_verifier_attestation_atomic(RecordVerifierAttestationParams {
            attestation: att,
            evidence_summary: serde_json::json!({
                "receipt_status": format!("{rec_status:?}"),
                "deterministic_checks_count": req.deterministic_checks.len(),
            }),
            created_by: principal.subject,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(stored_att_to_dto(stored))))
}

/// `GET /v1/tasks/{task_id}/verifier-attestations`
pub async fn list_verifier_attestations(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_task_id): Path<String>,
) -> Result<(StatusCode, Json<ListVerifierAttestationsResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let task_id = parse_task_id_param(&raw_task_id, rid)?;
    // CodeRabbit #32: Enforce project scope on attestation reads.
    require_task_access(&state, &principal, task_id, AuthAction::ReadState, rid).await?;
    let list = state
        .store
        .list_verifier_attestations_for_task(&principal.tenant_id, task_id, 50)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((
        StatusCode::OK,
        Json(ListVerifierAttestationsResponse {
            attestations: list.into_iter().map(stored_att_to_dto).collect(),
        }),
    ))
}

/// `POST /v1/gatekeeper/evaluate` — 100% deterministic Zero-LLM Gatekeeper.
pub async fn evaluate_gatekeeper(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<GatekeeperEvaluateRequest>,
) -> Result<(StatusCode, Json<GatekeeperEvaluateResponse>), ApiError> {
    let rid = req_id(&headers);
    let caller_is_worker = is_worker_token_caller(&headers);
    if caller_is_worker && req.approve_as_human {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkerSelfAttestationForbidden {
                reason: "orb_wt_ worker tokens cannot grant human approval".to_string(),
            }),
            rid,
        ));
    }
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let card = state
        .store
        .get_worker_card_by_id(&principal.tenant_id, req.worker_card_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkerCardNotFound {
                    card_id: req.worker_card_id.to_string(),
                }),
                rid,
            )
        })?;

    // CodeRabbit #32: Enforce BOTH tenant and project scope.
    require_task_access(
        &state,
        &principal,
        req.task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let task = state
        .store
        .get_task(req.task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {}", req.task_id)), rid)
        })?;
    // CodeRabbit #31 (INV-02): Fence release-token issuance against stale task epoch.
    if req.attempt_epoch < task.record.attempt_epoch {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::StaleEpoch {
                expected: task.record.attempt_epoch,
                presented: req.attempt_epoch,
            }),
            rid,
        ));
    }

    let binding = find_task_card_binding(&state, &principal.tenant_id, req.task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let task_card_digest_matches = binding
        .as_ref()
        .is_some_and(|(bound_card, bound_digest, _)| {
            bound_card.card_id == req.worker_card_id && *bound_digest == card.card_digest
        });
    let is_audit_probe = binding.as_ref().is_some_and(|(_, _, probe)| *probe);

    // CodeRabbit #33: Gate human approval on AuthAction::ApproveEffect (Developer cannot self-approve).
    let human_approved_by = if req.approve_as_human && !caller_is_worker {
        authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        Some(principal.subject.clone())
    } else {
        None
    };

    // HIGH-5: Surprise audit probe tasks MUST undergo explicit human review before releasing irreversible caps.
    if is_audit_probe && human_approved_by.is_none() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::GatekeeperApprovalRequired {
                reason: "scheduled audit probe task requires explicit human approval".to_string(),
            }),
            rid,
        ));
    }

    let now = OffsetDateTime::now_utc();
    // CodeRabbit #35: Derive authoritative risk class from card's compiled policy (caller cannot downgrade).
    let effective_risk = card
        .compiled_policy
        .action_risk_classes
        .get(&req.tool_id)
        .copied()
        .map(|card_risk| card_risk.max(req.action_risk_class))
        .unwrap_or(req.action_risk_class);
    let trust_tier = card
        .trust_states
        .get(&effective_risk)
        .copied()
        .unwrap_or(TrustTier::Manual);

    // HIGH-3: Use authoritative task TaintState (not substring scan of JSON) and verify receipt belongs to task + card.
    let task_taint_clean = task.taint_state == TaintState::Clean;
    let (receipt_verification, receipt_card_digest_match, receipt_taint_clean, resolved_receipt_id) =
        if let Some(rcpt_id) = req.receipt_id {
            match state
                .store
                .get_run_receipt(&principal.tenant_id, rcpt_id)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?
            {
                Some(r) => {
                    let st = verify_stored_receipt_offline(&state, &principal.tenant_id, &r, now)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let payload_task_matches = decode_receipt_payload_unverified(&r.envelope)
                        .map(|p| {
                            p.worker.task_id == req.task_id
                                && p.worker.tenant_id == principal.tenant_id
                        })
                        .unwrap_or(false);
                    (
                        Some(st),
                        payload_task_matches && task_card_digest_matches,
                        task_taint_clean,
                        Some(rcpt_id),
                    )
                }
                None => (None, false, false, None),
            }
        } else {
            (None, false, task_taint_clean, None)
        };

    // CodeRabbit #34: Match the verifier attestation strictly to the receipt being evaluated.
    let task_attestations = state
        .store
        .list_verifier_attestations_for_task(&principal.tenant_id, req.task_id, 50)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let latest_att = match resolved_receipt_id {
        Some(rcpt_id) => task_attestations
            .into_iter()
            .find(|a| a.attestation.receipt_id == rcpt_id),
        None => task_attestations.into_iter().next(),
    };

    // CodeRabbit #36: Do not trust deterministic_checks supplied by a Worker-role or orb_wt_ caller.
    let is_worker_role_only = caller_is_worker
        || principal
            .roles
            .iter()
            .all(|r| *r == orbit_core::Role::Worker);
    let trusted_checks = if is_worker_role_only {
        Vec::new()
    } else {
        req.deterministic_checks
    };

    let input = GatekeeperPolicyInput {
        card_status: card.status.as_str().to_string(),
        card_digest: card.card_digest.clone(),
        schedule_eligible: card.schedule_eligible,
        required_checks: card.manifest.required_checks.clone(),
        trust_tier,
        scope: ReleaseTokenRequestScope {
            tool_id: req.tool_id.clone(),
            action_class: req.action_class.clone(),
            target_digest: req.target_digest.clone(),
            action_risk_class: effective_risk,
        },
        receipt_verification,
        receipt_card_digest_match,
        receipt_taint_clean,
        verifier_attestation: latest_att.as_ref().map(|a| a.attestation.clone()),
        deterministic_checks: trusted_checks,
        human_approved_by: human_approved_by.clone(),
        now,
    };

    let verdict = evaluate_gatekeeper_policy(&input);
    match verdict.clone() {
        GatekeeperVerdict::Approved {
            ttl_seconds,
            approved_via,
            ..
        } => {
            let release_token_id = ReleaseTokenId::from_uuid(Uuid::new_v4());
            // HIGH-4: Never share worker_secret or fall back to a hardcoded literal secret.
            let secret = std::env::var("ORBIT_GATEKEEPER_SECRET")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| state.ops.gatekeeper_secret.clone())
                .ok_or_else(|| {
                    ApiError::from_state(
                        StateError::Core(CoreError::GatekeeperDenied {
                            reason:
                                "ORBIT_GATEKEEPER_SECRET must be configured in non-local auth mode"
                                    .to_string(),
                        }),
                        rid,
                    )
                })?;
            let raw_token = derive_gatekeeper_release_token(
                &secret,
                release_token_id,
                principal.tenant_id.as_str(),
                req.task_id,
                req.attempt_epoch,
                &card.card_digest,
                &req.tool_id,
                &req.target_digest,
            );
            let token_hash = sha256_hex(raw_token.as_bytes());
            let expires_at = now + Duration::seconds(ttl_seconds as i64);

            state
                .store
                .issue_gatekeeper_release_token_atomic(IssueGatekeeperTokenParams {
                    release_token_id,
                    tenant_id: principal.tenant_id.clone(),
                    task_id: req.task_id,
                    attempt_epoch: req.attempt_epoch,
                    card_digest: card.card_digest,
                    tool_id: req.tool_id,
                    action_class: req.action_class,
                    target_digest: req.target_digest,
                    action_risk_class: effective_risk,
                    token_hmac_sha256: token_hash,
                    approved_via,
                    approved_by: human_approved_by,
                    receipt_id: resolved_receipt_id,
                    attestation_id: latest_att.map(|a| a.attestation.attestation_id),
                    issued_at: now,
                    expires_at,
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;

            Ok((
                StatusCode::OK,
                Json(GatekeeperEvaluateResponse {
                    verdict,
                    release_token_id: Some(release_token_id),
                    release_token: Some(raw_token),
                    expires_at: Some(expires_at),
                }),
            ))
        }
        GatekeeperVerdict::Denied {
            error_code,
            reasons,
        } => {
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: WorkflowId::from_uuid(Uuid::nil()),
                    task_id: Some(req.task_id),
                    attempt_epoch: Some(req.attempt_epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::GatekeeperReleaseDenied,
                    detail: serde_json::json!({
                        "error_code": error_code,
                        "reasons": reasons,
                        "tool_id": req.tool_id,
                    }),
                })
                .await;
            Ok((
                StatusCode::FORBIDDEN,
                Json(GatekeeperEvaluateResponse {
                    verdict,
                    release_token_id: None,
                    release_token: None,
                    expires_at: None,
                }),
            ))
        }
    }
}

/// `GET /v1/gatekeeper/tokens`
pub async fn list_gatekeeper_tokens(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ListGatekeeperTokensQuery>,
) -> Result<(StatusCode, Json<ListGatekeeperTokensResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let task_id = query
        .task_id
        .as_deref()
        .map(|s| parse_task_id_param(s, rid))
        .transpose()?;
    let tokens = state
        .store
        .list_gatekeeper_release_tokens(&principal.tenant_id, task_id, query.limit.unwrap_or(100))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((
        StatusCode::OK,
        Json(ListGatekeeperTokensResponse {
            tokens: tokens.into_iter().map(stored_tok_to_dto).collect(),
        }),
    ))
}
