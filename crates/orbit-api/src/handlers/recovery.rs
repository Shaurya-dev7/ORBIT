//! F1.3 HTTP control-plane handlers for Scoped CoW Recovery (3-class effect honesty,
//! Lancet selective file revert, deterministic LIFO Saga compensators, and honest 3-mode replay).

use std::collections::BTreeMap;
use std::path::Path as FsPath;

use orbit_core::{
    classify_fork_effect_skip, normalize_workspace_rel_path, plan_selective_workspace_revert,
    sha256_hex, validate_replay_workspace_base, FileRevertAction, HonestReplayMode, RecoveryId,
    RecoveryPlanStatus, RecoveryScope, RegisteredCompensatorContract, SelectiveRevertPlanInput,
    WorkspaceId,
};
use orbit_protocol::{
    ExecuteRecoveryRequest, ExecuteRecoveryResponse, HonestReplayRequest, HonestReplayResponse,
    ListRecoveryExecutionsResponse, RecoveryExecutionDto, RecoveryPreviewRequest,
    RecoveryPreviewResponse, RegisterSagaCompensatorRequest, SagaCompensatorDto,
};
use orbit_state::ApplyWorkspaceRevertParams;

use super::*;

fn parse_ws_id(raw: &str, rid: Option<Uuid>) -> Result<WorkspaceId, ApiError> {
    Uuid::parse_str(raw)
        .map(WorkspaceId::from_uuid)
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: format!("invalid workspace_id '{raw}'"),
                }),
                rid,
            )
        })
}

async fn build_preview(
    state: &AppState,
    tenant_id: &TenantId,
    workspace_id: WorkspaceId,
    target_task_id: TaskId,
    scope: RecoveryScope,
    acknowledge_irreversible_effects: bool,
    rid: Option<Uuid>,
) -> Result<(orbit_state::StoredWorkspace, orbit_core::RecoveryPreview), ApiError> {
    let ws = state
        .store
        .get_workspace(tenant_id, workspace_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkspaceNotFound {
                    workspace_id: workspace_id.to_string(),
                }),
                rid,
            )
        })?;
    let target_deltas = state
        .store
        .list_workspace_commit_files_for_task(tenant_id, workspace_id, target_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let subsequent_deltas = state
        .store
        .list_subsequent_workspace_commit_files(tenant_id, workspace_id, target_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let current_versions: BTreeMap<String, u64> = state
        .store
        .list_workspace_files(tenant_id, workspace_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|f| (f.rel_path, f.file_version))
        .collect();
    let target_task_tenant = state
        .store
        .get_task_tenant(target_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("task {target_task_id} not found")),
                rid,
            )
        })?;
    if target_task_tenant != *tenant_id {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TenantAccessDenied {
                principal_tenant: tenant_id.to_string(),
                target_tenant: target_task_tenant.to_string(),
            }),
            rid,
        ));
    }
    let task_effects = state
        .store
        .list_effects_for_task(target_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let compensators: BTreeMap<String, RegisteredCompensatorContract> = state
        .store
        .list_saga_compensators(tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|c| (c.tool_id.clone(), c))
        .collect();

    let preview = plan_selective_workspace_revert(SelectiveRevertPlanInput {
        target_task_id,
        workspace_id,
        scope,
        acknowledge_irreversible_effects,
        target_file_deltas: &target_deltas,
        subsequent_file_deltas: &subsequent_deltas,
        current_file_versions: &current_versions,
        task_effects: &task_effects,
        compensators: &compensators,
    });
    Ok((ws, preview))
}

/// `POST /v1/workspaces/{workspace_id}/recover/preview`
pub async fn preview_workspace_recovery(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_ws_id): Path<String>,
    Json(req): Json<RecoveryPreviewRequest>,
) -> Result<Json<RecoveryPreviewResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let workspace_id = parse_ws_id(&raw_ws_id, rid)?;
    let ws_lock = super::workspaces::workspace_mutex(workspace_id);
    let _ws_guard = ws_lock.lock().await;
    let (_, preview) = build_preview(
        &state,
        &principal.tenant_id,
        workspace_id,
        req.target_task_id,
        req.scope,
        req.acknowledge_irreversible_effects,
        rid,
    )
    .await?;
    Ok(Json(RecoveryPreviewResponse { preview }))
}

/// `POST /v1/workspaces/{workspace_id}/recover/revert`
pub async fn execute_workspace_recovery(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_ws_id): Path<String>,
    Json(req): Json<ExecuteRecoveryRequest>,
) -> Result<(StatusCode, Json<ExecuteRecoveryResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let workspace_id = parse_ws_id(&raw_ws_id, rid)?;
    let ws_lock = super::workspaces::workspace_mutex(workspace_id);
    let _ws_guard = ws_lock.lock().await;

    let (ws, preview) = build_preview(
        &state,
        &principal.tenant_id,
        workspace_id,
        req.target_task_id,
        req.scope,
        req.acknowledge_irreversible_effects,
        rid,
    )
    .await?;

    if preview.status == RecoveryPlanStatus::BlockedIrreversible {
        if let Ok(Some(task)) = state.store.get_task(req.target_task_id).await {
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(req.target_task_id),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::WorkspaceRevertBlocked,
                    detail: serde_json::json!({
                        "actor": principal.subject,
                        "workspace_id": workspace_id,
                        "reason": "irreversible_or_outcome_unknown",
                        "irreversible_count": preview.irreversible_effects.len(),
                    }),
                })
                .await;
        }
        return Err(ApiError::from_state(
            StateError::Core(CoreError::RecoveryIrreversibleBlocked {
                reason: format!(
                    "{} irreversible/OUTCOME_UNKNOWN external effect(s) prevent full revert; retry with scope='local_workspace_only' and acknowledge_irreversible_effects=true",
                    preview.irreversible_effects.len()
                ),
            }),
            rid,
        ));
    }

    let mut apply_actions = Vec::new();
    let mut skipped_conflicts = Vec::new();
    for action in preview.file_actions {
        if matches!(action, FileRevertAction::DependencyConflict { .. }) {
            skipped_conflicts.push(action);
        } else {
            apply_actions.push(action);
        }
    }
    if !skipped_conflicts.is_empty() && !req.skip_conflicted_files {
        let names: Vec<String> = skipped_conflicts
            .iter()
            .filter_map(|a| match a {
                FileRevertAction::DependencyConflict {
                    rel_path,
                    conflicting_task_ids,
                    ..
                } => Some(format!(
                    "{rel_path} (modified by {:?})",
                    conflicting_task_ids
                )),
                _ => None,
            })
            .collect();
        if let Ok(Some(task)) = state.store.get_task(req.target_task_id).await {
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(req.target_task_id),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::WorkspaceRevertBlocked,
                    detail: serde_json::json!({
                        "actor": principal.subject,
                        "workspace_id": workspace_id,
                        "reason": "dependency_conflict",
                        "conflicting_files": names,
                    }),
                })
                .await;
        }
        return Err(ApiError::from_state(
            StateError::Core(CoreError::RecoveryDependencyConflict {
                reason: format!(
                    "sibling task(s) modified target file(s): {}",
                    names.join(", ")
                ),
            }),
            rid,
        ));
    }

    // Load pre-image blobs from ArtifactStore BEFORE mutating DB or disk.
    let mut disk_reverts: Vec<(std::path::PathBuf, Option<Vec<u8>>)> = Vec::new();
    let canon_root = std::fs::canonicalize(FsPath::new(&ws.root_path)).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: ws.root_path.clone(),
                reason: format!("workspace root unavailable: {e}"),
            }),
            rid,
        )
    })?;
    for action in &apply_actions {
        match action {
            FileRevertAction::RestoreContent {
                rel_path,
                restore_to_sha256,
                restore_artifact_ref,
                ..
            } => {
                let norm = normalize_workspace_rel_path(rel_path)
                    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
                let digest_str = restore_artifact_ref
                    .clone()
                    .unwrap_or_else(|| restore_to_sha256.to_string());
                let digest = ContentDigest::new(digest_str)
                    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
                let pref = orbit_core::PayloadRef::Blob {
                    digest,
                    media_type: "application/octet-stream".to_string(),
                    byte_len: 0,
                };
                let bytes = state.artifacts.get_bytes(&pref).await.map_err(|e| {
                    ApiError::from_state(
                        StateError::Core(CoreError::RecoverySnapshotMissing {
                            rel_path: norm.clone(),
                            reason: e.to_string(),
                        }),
                        rid,
                    )
                })?;
                disk_reverts.push((canon_root.join(norm), Some(bytes)));
            }
            FileRevertAction::DeleteCreatedFile { rel_path, .. } => {
                let norm = normalize_workspace_rel_path(rel_path)
                    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
                disk_reverts.push((canon_root.join(norm), None));
            }
            FileRevertAction::DependencyConflict { .. } => {}
        }
    }

    // Validate & commit atomic workspace revert BEFORE firing any external Saga compensators (HIGH-3).
    // If a concurrent sibling commit changed a file version since preview, this fails cleanly with
    // 409 RECOVERY_DEPENDENCY_CONFLICT and ZERO external Saga compensators are invoked.
    let task = state
        .store
        .get_task(req.target_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("task {} not found", req.target_task_id)),
                rid,
            )
        })?;

    let final_status = if !preview.irreversible_effects.is_empty() {
        RecoveryPlanStatus::PartialLocalOnly
    } else if !skipped_conflicts.is_empty() {
        RecoveryPlanStatus::DependencyConflict
    } else {
        RecoveryPlanStatus::Ready
    };

    let mut compensated_sagas = preview.saga_compensations;
    let stored = state
        .store
        .apply_workspace_revert_atomic(ApplyWorkspaceRevertParams {
            recovery_id: RecoveryId::from_uuid(Uuid::new_v4()),
            tenant_id: principal.tenant_id.clone(),
            workspace_id,
            target_task_id: req.target_task_id,
            workflow_id: task.record.workflow_id,
            recovery_scope: req.scope,
            status: final_status,
            file_actions: apply_actions,
            skipped_conflicts,
            compensated_sagas: compensated_sagas.clone(),
            untouched_irreversible: preview.irreversible_effects,
            actor: principal.subject.clone(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    // Now that the atomic DB revert succeeded (no TOCTOU conflict), execute optional LIFO Saga compensators.
    if req.run_saga_compensations && !compensated_sagas.is_empty() {
        let Some(ref tg) = state.tool_gateway else {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::SagaCompensatorMissing {
                    tool_id: "tool_gateway_unavailable".to_string(),
                }),
                rid,
            ));
        };
        for step in &mut compensated_sagas {
            let invoke_res = tg
                .invoke_tool(orbit_gateway::ToolInvokeInput {
                    task_id: req.target_task_id,
                    attempt_epoch: task.record.attempt_epoch,
                    req: InvokeToolRequest {
                        tool_name: step.compensator_tool_id.clone(),
                        step_key: Some(
                            StepKey::new(format!("saga-comp-{}-{}", step.step_seq, step.effect_id))
                                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
                        ),
                        idempotency_key: Some(
                            orbit_core::IdempotencyKey::new(format!(
                                "saga-comp-{}-{}",
                                step.effect_id, step.step_seq
                            ))
                            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
                        ),
                        arguments: step.compensator_args.clone(),
                        observed_definition_digest: None,
                        approved_taint_override: false,
                        release_token: None,
                    },
                })
                .await;
            match invoke_res {
                Ok(_) => step.status = "compensated".to_string(),
                Err(err) => {
                    tracing::warn!(
                        target_task_id = %req.target_task_id,
                        compensator = %step.compensator_tool_id,
                        error = %err,
                        "saga compensator invocation failed"
                    );
                    step.status = "failed".to_string();
                }
            }
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: task.record.workflow_id,
                    task_id: Some(req.target_task_id),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::SagaCompensationExecuted,
                    detail: serde_json::json!({
                        "actor": principal.subject,
                        "workspace_id": workspace_id,
                        "effect_id": step.effect_id,
                        "compensator_tool_id": step.compensator_tool_id,
                        "step_seq": step.step_seq,
                        "status": step.status,
                    }),
                })
                .await;
        }
    }

    // Apply canonical disk reverts after atomic DB commit succeeded.
    for (target_path, maybe_bytes) in disk_reverts {
        match maybe_bytes {
            Some(bytes) => {
                if let Some(parent) = target_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::write(&target_path, bytes).map_err(|e| {
                    ApiError::from_state(
                        StateError::Core(CoreError::WorkspacePathInvalid {
                            path: target_path.to_string_lossy().to_string(),
                            reason: format!("failed to restore canonical file: {e}"),
                        }),
                        rid,
                    )
                })?;
            }
            None if target_path.exists() && target_path.is_file() => {
                std::fs::remove_file(&target_path).map_err(|e| {
                    ApiError::from_state(
                        StateError::Core(CoreError::WorkspacePathInvalid {
                            path: target_path.to_string_lossy().to_string(),
                            reason: format!("failed to delete created file: {e}"),
                        }),
                        rid,
                    )
                })?;
            }
            None => {}
        }
    }

    let mut badges = Vec::new();
    if !stored.reverted_files.is_empty() {
        badges.push("REVERTED_LOCAL".to_string());
    }
    if compensated_sagas.iter().any(|s| s.status == "compensated") {
        badges.push("COMPENSATED_SAGA".to_string());
    }
    if !stored.untouched_irreversible.is_empty() {
        badges.push("IRREVERSIBLE_EXTERNAL".to_string());
    }

    Ok((
        StatusCode::OK,
        Json(ExecuteRecoveryResponse {
            recovery_id: stored.recovery_id,
            workspace_id,
            target_task_id: req.target_task_id,
            scope: req.scope,
            status: stored.status,
            reverted_local_files: stored.reverted_files,
            compensated_sagas,
            skipped_dependency_conflicts: stored.skipped_conflicts,
            untouched_irreversible_effects: stored.untouched_irreversible,
            badges,
        }),
    ))
}

/// `POST /v1/tasks/{task_id}/replay/honest`
pub async fn honest_replay_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_task_id): Path<String>,
    Json(req): Json<HonestReplayRequest>,
) -> Result<Json<HonestReplayResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let source_task_id = ensure_task_in_tenant(&state, &principal, &raw_task_id, rid).await?;
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let source = state
        .store
        .get_task(source_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("task {source_task_id} not found")),
                rid,
            )
        })?;
    let checkpoints = state
        .store
        .list_checkpoints(source_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let effects = state
        .store
        .list_effects_for_task(source_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let receipts = state
        .store
        .list_run_receipts_for_task(&principal.tenant_id, source_task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let receipt_summary = receipts.first().map(|r| {
        serde_json::json!({
            "receipt_id": r.receipt_id,
            "signer_kid": r.signer_kid,
            "signer_trust_tier": r.signer_trust_tier,
            "signer_seq": r.signer_seq,
            "pre_redaction_payload_sha256": r.pre_redaction_payload_sha256,
            "redacted": r.redacted,
        })
    });

    // Compute base_tree_sha from workspace manifest when workspace_id is provided.
    let actual_base_tree_sha = if let Some(ws_id) = req.workspace_id {
        let ws = state
            .store
            .get_workspace(&principal.tenant_id, ws_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(
                    StateError::Core(CoreError::WorkspaceNotFound {
                        workspace_id: ws_id.to_string(),
                    }),
                    rid,
                )
            })?;
        let manifest = orbit_sandbox::WorkspaceManifest::capture(FsPath::new(&ws.root_path))
            .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?;
        Some(
            manifest
                .tree_sha256()
                .map_err(|e| ApiError::from_state(StateError::Core(e.into_core()), rid))?,
        )
    } else {
        None
    };

    if let (Some(expected), Some(actual)) = (&req.expected_base_tree_sha, &actual_base_tree_sha) {
        validate_replay_workspace_base(expected, actual)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }

    match req.mode {
        HonestReplayMode::ForensicInspect => Ok(Json(HonestReplayResponse {
            mode: req.mode,
            source_task_id,
            forked_task_id: None,
            base_tree_sha: actual_base_tree_sha,
            receipt_summary,
            replayed_steps: Vec::new(),
            skipped_committed_effects: Vec::new(),
            zero_external_io: true,
        })),
        HonestReplayMode::RecordedReplay => {
            let replayed_steps = checkpoints.iter().map(|c| c.step_key.to_string()).collect();
            Ok(Json(HonestReplayResponse {
                mode: req.mode,
                source_task_id,
                forked_task_id: None,
                base_tree_sha: actual_base_tree_sha,
                receipt_summary,
                replayed_steps,
                skipped_committed_effects: Vec::new(),
                zero_external_io: true,
            }))
        }
        HonestReplayMode::HybridFork => {
            authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
            let fork_task_id = TaskId::from_uuid(Uuid::new_v4());
            let req_digest = ContentDigest::new(sha256_hex(
                format!("hybrid-fork:{source_task_id}:{:?}", req.fork_after_step).as_bytes(),
            ))
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
            let _created = state
                .store
                .create_replay_task(orbit_state::CreateReplayTaskParams {
                    replay_task_id: fork_task_id,
                    source_task_id,
                    mode: ExecutionMode::HybridFork,
                    fork_after_step: req.fork_after_step.clone(),
                    input_override: None,
                    idempotency_key: orbit_core::IdempotencyKey::new(format!(
                        "hybrid-fork-{fork_task_id}"
                    ))
                    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
                    request_digest: req_digest,
                    now,
                })
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            state.supervisor.notify_work();

            let mut skipped_committed_effects = Vec::new();
            for eff in &effects {
                if classify_fork_effect_skip(eff.status) {
                    skipped_committed_effects.push(serde_json::json!({
                        "effect_id": eff.effect_id,
                        "capability": eff.capability.canonical(),
                        "idempotency_key": eff.idempotency_key.to_string(),
                        "status": "ALREADY_COMMITTED_SKIPPED",
                    }));
                }
            }
            let _ = state
                .store
                .record_event(RecordEventParams {
                    ts: now,
                    workflow_id: source.record.workflow_id,
                    task_id: Some(fork_task_id),
                    attempt_epoch: Some(source.record.attempt_epoch),
                    execution_mode: ExecutionMode::HybridFork,
                    kind: EventKind::WorkspaceHybridForkCreated,
                    detail: serde_json::json!({
                        "actor": principal.subject,
                        "source_task_id": source_task_id,
                        "forked_task_id": fork_task_id,
                        "workspace_id": req.workspace_id,
                        "fork_after_step": req.fork_after_step,
                        "skipped_committed_count": skipped_committed_effects.len(),
                    }),
                })
                .await;
            let replayed_steps = checkpoints.iter().map(|c| c.step_key.to_string()).collect();
            Ok(Json(HonestReplayResponse {
                mode: req.mode,
                source_task_id,
                forked_task_id: Some(fork_task_id),
                base_tree_sha: actual_base_tree_sha,
                receipt_summary,
                replayed_steps,
                skipped_committed_effects,
                zero_external_io: false,
            }))
        }
    }
}

/// `POST /v1/tools/{tool_id}/compensator`
pub async fn register_saga_compensator(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(tool_id): Path<String>,
    Json(req): Json<RegisterSagaCompensatorRequest>,
) -> Result<Json<SagaCompensatorDto>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTool)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let clean_tool_id = tool_id.trim();
    let clean_comp_id = req.compensator_tool_id.trim();
    if clean_tool_id.is_empty() || clean_comp_id.is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "tool_id and compensator_tool_id must not be empty".to_string(),
            }),
            rid,
        ));
    }
    let contract = RegisteredCompensatorContract {
        tool_id: clean_tool_id.to_string(),
        compensator_tool_id: clean_comp_id.to_string(),
        arg_mapping_json: req.arg_mapping_json,
        reversibility_class: req.reversibility_class,
    };
    state
        .store
        .upsert_saga_compensator(&principal.tenant_id, &contract, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(SagaCompensatorDto {
        tool_id: contract.tool_id,
        compensator_tool_id: contract.compensator_tool_id,
        arg_mapping_json: contract.arg_mapping_json,
        reversibility_class: contract.reversibility_class,
    }))
}

#[derive(serde::Deserialize, Default)]
pub struct ListRecoveryQuery {
    pub workspace_id: Option<String>,
    pub limit: Option<u32>,
}

/// `GET /v1/recovery/executions`
pub async fn list_recovery_executions(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ListRecoveryQuery>,
) -> Result<Json<ListRecoveryExecutionsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let ws_id = q
        .workspace_id
        .as_deref()
        .map(|s| parse_ws_id(s, rid))
        .transpose()?;
    let rows = state
        .store
        .list_recovery_executions(&principal.tenant_id, ws_id, q.limit.unwrap_or(100))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let executions = rows
        .into_iter()
        .map(|r| RecoveryExecutionDto {
            recovery_id: r.recovery_id,
            workspace_id: r.workspace_id,
            target_task_id: r.target_task_id,
            recovery_scope: r.recovery_scope,
            status: r.status,
            reverted_files: r.reverted_files,
            skipped_conflicts: r.skipped_conflicts,
            compensated_sagas: r.compensated_sagas,
            untouched_irreversible: r.untouched_irreversible,
            actor: r.actor,
            created_at: r.created_at,
        })
        .collect();
    Ok(Json(ListRecoveryExecutionsResponse { executions }))
}
