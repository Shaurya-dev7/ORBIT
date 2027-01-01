//! F1.2 HTTP control-plane handlers for signed Run Receipts (`orbit.receipt.v1`),
//! signing key rotation/revocation, public keyring export, and clean `action_outcome_evidence`.

use std::collections::BTreeMap;

use orbit_core::{
    canonical_json_bytes, decode_receipt_payload_unverified, sha256_hex, verify_receipt_offline,
    ActionOutcomeRecord, EffectReversibilityClass, PiiPolicyConfig, ReceiptId,
    RunReceiptUnsignedInput, WorkerIdentityBinding, WorkspaceProof, RECEIPT_SCHEMA_VERSION,
};
use orbit_protocol::{
    ActionOutcomeEvidenceDto, ActionOutcomeEvidenceListResponse, ListReceiptsResponse,
    MintReceiptRequest, ReceiptKeyringResponse, RevokeSigningKeyRequest, RotateSigningKeyResponse,
    RunReceiptResponse, VerifyReceiptRequest, VerifyReceiptResponse,
};
use orbit_state::{SaveRunReceiptParams, StoredRunReceipt};

use super::*;

fn stored_receipt_to_dto(
    stored: StoredRunReceipt,
    rid: Option<Uuid>,
) -> Result<RunReceiptResponse, ApiError> {
    let payload = decode_receipt_payload_unverified(&stored.envelope)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    Ok(RunReceiptResponse {
        receipt_id: stored.receipt_id,
        tenant_id: stored.tenant_id.to_string(),
        task_id: stored.task_id,
        attempt_epoch: stored.attempt_epoch,
        workspace_id: stored.workspace_id,
        commit_id: stored.commit_id,
        worker_id: stored.worker_id,
        schema_version: stored.schema_version,
        signer_kid: stored.signer_kid,
        signer_trust_tier: stored.signer_trust_tier,
        signer_seq: stored.signer_seq,
        pre_redaction_payload_sha256: stored.pre_redaction_payload_sha256,
        redacted: stored.redacted,
        envelope: stored.envelope,
        payload,
        signed_at: stored.signed_at,
    })
}

async fn sync_keyring_to_store(
    state: &AppState,
    tenant_id: &TenantId,
    signer: &dyn orbit_signer::ReceiptSigner,
    rid: Option<Uuid>,
) -> Result<Vec<orbit_core::SigningKeyRecord>, ApiError> {
    let keys = signer
        .list_public_keys()
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
    for k in &keys {
        state
            .store
            .upsert_receipt_signing_key(tenant_id, k)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }
    Ok(keys)
}

fn redact_json_value(value: serde_json::Value, cfg: &PiiPolicyConfig) -> (serde_json::Value, bool) {
    match value {
        serde_json::Value::String(s) => {
            let mut vault = orbit_core::PiiTokenVault::default();
            let res = orbit_core::scan_and_transform_text(&s, cfg, Some(&mut vault));
            match res {
                Ok(out) => {
                    let changed = out.transformed_text != s || out.total_redactions > 0;
                    (serde_json::Value::String(out.transformed_text), changed)
                }
                Err(_) => (serde_json::Value::String(s), false),
            }
        }
        serde_json::Value::Array(arr) => {
            let mut any = false;
            let out = arr
                .into_iter()
                .map(|v| {
                    let (rv, c) = redact_json_value(v, cfg);
                    any |= c;
                    rv
                })
                .collect();
            (serde_json::Value::Array(out), any)
        }
        serde_json::Value::Object(map) => {
            let mut any = false;
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let (rv, c) = redact_json_value(v, cfg);
                any |= c;
                out.insert(k, rv);
            }
            (serde_json::Value::Object(out), any)
        }
        other => (other, false),
    }
}

/// `POST /v1/tasks/{task_id}/receipts`
pub async fn mint_task_receipt(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_task_id): Path<String>,
    Json(req): Json<MintReceiptRequest>,
) -> Result<(StatusCode, Json<RunReceiptResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let task_id = ensure_task_in_tenant(&state, &principal, &raw_task_id, rid).await?;
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let task = state
        .store
        .get_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("task {task_id} not found")),
                rid,
            )
        })?;

    // Compute effect counts straight from authoritative side_effects ledger + saga_compensators (MED-6).
    let effects = state
        .store
        .list_effects_for_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let compensators: BTreeMap<String, orbit_core::RegisteredCompensatorContract> = state
        .store
        .list_saga_compensators(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|c| (c.tool_id.clone(), c))
        .collect();
    let mut effect_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut outcome_unknown_count = 0u64;
    let mut compensatable_saga_count = 0u64;
    let mut irreversible_count = 0u64;
    for eff in &effects {
        if eff.status == EffectStatus::OutcomeUnknown {
            outcome_unknown_count += 1;
            irreversible_count += 1;
            continue;
        }
        let cap_key = eff.capability.canonical();
        let tool_lookup = match &eff.capability {
            orbit_core::Capability::McpTool { tool, .. } => tool.as_str(),
            _ => cap_key.as_str(),
        };
        let contract = compensators
            .get(&cap_key)
            .or_else(|| compensators.get(tool_lookup));
        if matches!(
            contract,
            Some(c) if c.reversibility_class == EffectReversibilityClass::CompensatableSaga
        ) {
            compensatable_saga_count += 1;
        } else {
            irreversible_count += 1;
        }
    }
    effect_counts.insert("outcome_unknown".to_string(), outcome_unknown_count);
    effect_counts.insert(
        "local_workspace".to_string(),
        u64::from(req.workspace_id.is_some()),
    );
    effect_counts.insert("compensatable_saga".to_string(), compensatable_saga_count);
    effect_counts.insert("irreversible_external".to_string(), irreversible_count);

    let workspace_proof = match (
        req.workspace_id,
        req.base_tree_sha,
        req.post_tree_sha,
        req.diff_sha256,
    ) {
        (Some(workspace_id), Some(base_tree_sha), Some(post_tree_sha), Some(diff_sha256)) => {
            Some(WorkspaceProof {
                workspace_id,
                commit_id: req.commit_id.clone(),
                base_tree_sha,
                post_tree_sha,
                diff_sha256,
                diff_artifact_ref: req.diff_artifact_ref.clone(),
                files_changed: req.files_changed.clone(),
            })
        }
        _ => None,
    };

    // Derive WorkerIdentityBinding strictly from authenticated task/principal state (HIGH-5).
    // Non-Local callers (ApiKey / OidcJwt) can NEVER spoof worker_id or upgrade sandbox_enforcement_tier.
    let (worker_id, authoritative_tier) =
        if matches!(principal.auth_method, orbit_core::AuthMethod::Local) {
            (
                req.worker_id
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| principal.subject.clone()),
                req.sandbox_enforcement_tier
                    .unwrap_or(orbit_core::SandboxEnforcementTier::UnenforcedDev),
            )
        } else {
            (
                principal.subject.clone(),
                orbit_core::SandboxEnforcementTier::UnenforcedDev,
            )
        };
    let att_input = format!(
        "{}:{}:{}:{}:{}",
        principal.tenant_id, task_id, task.record.attempt_epoch, worker_id, task.agent_version
    );
    let worker_attestation_sha256 = ContentDigest::new(sha256_hex(att_input.as_bytes()))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let worker = WorkerIdentityBinding {
        tenant_id: principal.tenant_id.clone(),
        project_id: None,
        workflow_id: Some(task.record.workflow_id),
        task_id,
        attempt_epoch: task.record.attempt_epoch,
        worker_id: worker_id.clone(),
        worker_pool_id: req.worker_pool_id,
        worker_attestation_sha256,
        sandbox_enforcement_tier: authoritative_tier,
    };

    let action_outcomes = if req.action_outcomes.is_empty() {
        vec![ActionOutcomeRecord {
            action_class: if workspace_proof.is_some() {
                "workspace.commit".to_string()
            } else {
                "task.execution".to_string()
            },
            reversibility_class: if workspace_proof.is_some() {
                EffectReversibilityClass::LocalWorkspace
            } else if !effects.is_empty() {
                EffectReversibilityClass::IrreversibleExternal
            } else {
                EffectReversibilityClass::LocalWorkspace
            },
            verification_status: "unverified".to_string(),
            conflict_status: match task.record.state {
                TaskState::Conflicted => "conflicted".to_string(),
                TaskState::Quarantined => "quarantined".to_string(),
                _ => "clean".to_string(),
            },
            human_override: None,
        }]
    } else {
        req.action_outcomes
    };

    // Compute pre_redaction_payload_sha256 BEFORE applying any PII/secret scrubbing.
    let pre_redaction_doc = serde_json::json!({
        "task_id": task_id,
        "attempt_epoch": task.record.attempt_epoch,
        "workspace_proof": &workspace_proof,
        "tool_calls": &req.tool_calls,
        "verifier_verdicts": &req.verifier_verdicts,
        "effect_counts": &effect_counts,
        "action_outcomes": &action_outcomes,
    });
    let pre_redaction_bytes = canonical_json_bytes(&pre_redaction_doc)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let pre_redaction_payload_sha256 = ContentDigest::new(sha256_hex(&pre_redaction_bytes))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let (tool_calls, verifier_verdicts, redacted) = if req.redact_pii {
        let pii_cfg = PiiPolicyConfig {
            enabled: true,
            action: orbit_core::PiiAction::Mask,
            ..PiiPolicyConfig::default()
        };
        let mut any = false;
        let tc: Vec<orbit_core::ToolCallProofEntry> = req
            .tool_calls
            .into_iter()
            .map(|mut entry| {
                let raw_name = std::mem::take(&mut entry.tool_name);
                let (rv, c) = redact_json_value(serde_json::Value::String(raw_name), &pii_cfg);
                entry.tool_name = match rv {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                any |= c;
                entry
            })
            .collect();
        let v = req
            .verifier_verdicts
            .into_iter()
            .map(|val| {
                let (rv, c) = redact_json_value(val, &pii_cfg);
                any |= c;
                rv
            })
            .collect();
        (tc, v, any)
    } else {
        (req.tool_calls, req.verifier_verdicts, false)
    };

    let receipt_id = ReceiptId::from_uuid(Uuid::new_v4());
    let unsigned = RunReceiptUnsignedInput {
        receipt_id,
        worker,
        workspace_proof,
        tool_calls,
        verifier_verdicts,
        effect_counts,
        action_outcomes,
        pre_redaction_payload_sha256,
        redacted,
        started_at: task.record.created_at,
        completed_at: now,
    };

    let signer = state
        .ops
        .receipt_signer()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let envelope = signer
        .sign_receipt_payload(unsigned)
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
    let _ = sync_keyring_to_store(&state, &principal.tenant_id, signer.as_ref(), rid).await?;
    let payload = decode_receipt_payload_unverified(&envelope)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let stored = state
        .store
        .save_run_receipt_atomic(SaveRunReceiptParams {
            tenant_id: principal.tenant_id.clone(),
            workflow_id: task.record.workflow_id,
            execution_mode: task.execution_mode,
            envelope,
            payload,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((
        StatusCode::CREATED,
        Json(stored_receipt_to_dto(stored, rid)?),
    ))
}

#[derive(serde::Deserialize, Default)]
pub struct ListReceiptsQuery {
    pub task_id: Option<String>,
    pub workspace_id: Option<String>,
    pub limit: Option<u32>,
}

/// `GET /v1/receipts`
pub async fn list_receipts(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ListReceiptsQuery>,
) -> Result<Json<ListReceiptsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let task_id = q
        .task_id
        .as_deref()
        .map(|s| Uuid::parse_str(s).map(TaskId::from_uuid))
        .transpose()
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "invalid task_id query parameter".to_string(),
                }),
                rid,
            )
        })?;
    let workspace_id = q
        .workspace_id
        .as_deref()
        .map(|s| Uuid::parse_str(s).map(orbit_core::WorkspaceId::from_uuid))
        .transpose()
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "invalid workspace_id query parameter".to_string(),
                }),
                rid,
            )
        })?;
    let rows = state
        .store
        .list_run_receipts_for_tenant(
            &principal.tenant_id,
            task_id,
            workspace_id,
            q.limit.unwrap_or(100),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut receipts = Vec::with_capacity(rows.len());
    for row in rows {
        receipts.push(stored_receipt_to_dto(row, rid)?);
    }
    Ok(Json(ListReceiptsResponse { receipts }))
}

/// `GET /v1/receipts/{receipt_id}`
pub async fn get_receipt(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Result<Json<RunReceiptResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let receipt_id = Uuid::parse_str(&raw_id)
        .map(ReceiptId::from_uuid)
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: format!("invalid receipt_id '{raw_id}'"),
                }),
                rid,
            )
        })?;
    let stored = state
        .store
        .get_run_receipt(&principal.tenant_id, receipt_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ReceiptNotFound { receipt_id: raw_id }),
                rid,
            )
        })?;
    Ok(Json(stored_receipt_to_dto(stored, rid)?))
}

/// `POST /v1/receipts/{receipt_id}/verify`
pub async fn verify_receipt(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
    body: Option<Json<VerifyReceiptRequest>>,
) -> Result<Json<VerifyReceiptResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let receipt_id = Uuid::parse_str(&raw_id)
        .map(ReceiptId::from_uuid)
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: format!("invalid receipt_id '{raw_id}'"),
                }),
                rid,
            )
        })?;
    let stored = state
        .store
        .get_run_receipt(&principal.tenant_id, receipt_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::ReceiptNotFound { receipt_id: raw_id }),
                rid,
            )
        })?;
    let req = body.map(|b| b.0).unwrap_or_default();

    // Detect direct DB tampering of `run_receipts.payload_json` against the signed envelope payload.
    let signed_payload = decode_receipt_payload_unverified(&stored.envelope).ok();
    let db_payload: Option<orbit_core::RunReceiptPayload> =
        serde_json::from_str(&stored.payload_json).ok();
    if db_payload.is_none() || db_payload != signed_payload {
        return Ok(Json(VerifyReceiptResponse {
            result: orbit_core::ReceiptVerificationResult {
                status: orbit_core::ReceiptVerificationStatus::TamperedPayload,
                valid: false,
                receipt_id: Some(stored.receipt_id),
                kid: stored.signer_kid,
                signer_trust_tier: Some(stored.signer_trust_tier),
                signer_seq: Some(stored.signer_seq),
                revoked_after_signing: false,
                detail: "stored payload_json does not match signed envelope payload".to_string(),
            },
        }));
    }

    let keyring = state
        .store
        .list_receipt_signing_keys(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let result = verify_receipt_offline(
        &stored.envelope,
        &keyring,
        req.expected_worker.as_ref(),
        req.strict_reject_revoked,
    );
    Ok(Json(VerifyReceiptResponse { result }))
}

/// `GET /v1/keys/receipts` — exports public verifying keys only (never private keys).
pub async fn list_receipt_keys(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ReceiptKeyringResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let signer = state
        .ops
        .receipt_signer()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let keys = sync_keyring_to_store(&state, &principal.tenant_id, signer.as_ref(), rid).await?;
    Ok(Json(ReceiptKeyringResponse {
        schema_version: RECEIPT_SCHEMA_VERSION.to_string(),
        keys,
    }))
}

/// `POST /v1/keys/receipts/rotate` — admin-only signing key rotation.
pub async fn rotate_receipt_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<RotateSigningKeyResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTenant)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let signer = state
        .ops
        .receipt_signer()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let active_key = signer
        .rotate_key()
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
    let _ = sync_keyring_to_store(&state, &principal.tenant_id, signer.as_ref(), rid).await?;
    Ok(Json(RotateSigningKeyResponse { active_key }))
}

/// `POST /v1/keys/receipts/{kid}/revoke` — admin-only signing key revocation.
pub async fn revoke_receipt_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(kid): Path<String>,
    Json(req): Json<RevokeSigningKeyRequest>,
) -> Result<Json<orbit_core::SigningKeyRecord>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTenant)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let signer = state
        .ops
        .receipt_signer()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let revoked = signer
        .revoke_key(&kid, &req.reason)
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
    let _ = sync_keyring_to_store(&state, &principal.tenant_id, signer.as_ref(), rid).await?;
    Ok(Json(revoked))
}

#[derive(serde::Deserialize, Default)]
pub struct ActionOutcomesQuery {
    pub action_class: Option<String>,
    pub limit: Option<u32>,
}

/// `GET /v1/evidence/action-outcomes`
pub async fn list_action_outcome_evidence(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ActionOutcomesQuery>,
) -> Result<Json<ActionOutcomeEvidenceListResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let rows = state
        .store
        .list_action_outcome_evidence(
            &principal.tenant_id,
            q.action_class.as_deref(),
            q.limit.unwrap_or(200),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let evidence = rows
        .into_iter()
        .map(|r| ActionOutcomeEvidenceDto {
            evidence_id: r.evidence_id,
            receipt_id: r.receipt_id,
            task_id: r.task_id,
            attempt_epoch: r.attempt_epoch,
            action_class: r.action_class,
            reversibility_class: r.reversibility_class,
            verification_status: r.verification_status,
            conflict_status: r.conflict_status,
            human_override: r.human_override,
            recorded_at: r.recorded_at,
        })
        .collect();
    Ok(Json(ActionOutcomeEvidenceListResponse { evidence }))
}
