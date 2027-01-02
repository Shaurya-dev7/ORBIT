//! Fenced workspace coordination handlers (F1.1: STORM read-set OCC, sandbox tier enforcement,
//! mediated reads/commits, and task quarantine).

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use base64::Engine as _;
use orbit_core::{
    check_enforcement_tier, normalize_workspace_rel_path, sha256_hex, AuthorizationDecision,
    Capability, TaintState, WildcardPolicy, WorkspaceId, WorkspacePatchOp,
    DEFAULT_WORKSPACE_RESERVATION_TTL_SECS,
};
use orbit_protocol::{
    ClearQuarantineRequest, ListWorkspaceFilesResponse, ListWorkspaceLeasesResponse,
    ListWorkspacesResponse, QuarantineTaskRequest, RegisterWorkspaceRequest,
    WorkspaceCommitRequest, WorkspaceCommitResponse, WorkspaceDto, WorkspaceFileDto,
    WorkspaceReadRequest, WorkspaceReadResponse,
};
use orbit_state::{
    CommitWorkspacePatchOutcome, CommitWorkspacePatchParams, RecordWorkspaceReadParams,
    RegisterWorkspaceParams, StoredWorkspace, StoredWorkspaceFile,
};

use super::*;

static WORKSPACE_LOCKS: OnceLock<Mutex<HashMap<WorkspaceId, Weak<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

pub(super) fn workspace_mutex(workspace_id: WorkspaceId) -> Arc<tokio::sync::Mutex<()>> {
    let map = WORKSPACE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|_, w| w.strong_count() > 0);
    if let Some(existing) = guard.get(&workspace_id).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    guard.insert(workspace_id, Arc::downgrade(&lock));
    lock
}

fn rollback_disk_backups(backups: &[(PathBuf, Option<Vec<u8>>)]) {
    for (path, prev) in backups.iter().rev() {
        match prev {
            Some(bytes) => {
                let _ = std::fs::write(path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

fn ws_to_dto(w: StoredWorkspace) -> WorkspaceDto {
    WorkspaceDto {
        workspace_id: w.workspace_id,
        tenant_id: w.tenant_id.to_string(),
        project_id: w.project_id,
        name: w.name,
        root_path: w.root_path,
        enforcement_policy: w.enforcement_policy,
        created_at: w.created_at,
    }
}

fn ws_file_to_dto(f: StoredWorkspaceFile) -> WorkspaceFileDto {
    WorkspaceFileDto {
        workspace_id: f.workspace_id,
        rel_path: f.rel_path,
        file_version: f.file_version,
        content_sha256: f.content_sha256,
        byte_len: f.byte_len,
        updated_by_task_id: f.updated_by_task_id,
        updated_by_epoch: f.updated_by_epoch,
        updated_at: f.updated_at,
    }
}

fn parse_workspace_id(raw: &str, rid: Option<Uuid>) -> Result<WorkspaceId, ApiError> {
    let uuid = Uuid::parse_str(raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid workspace_id '{raw}'"),
            }),
            rid,
        )
    })?;
    Ok(WorkspaceId::from_uuid(uuid))
}

fn resolve_confined_path(
    root: &FsPath,
    rel_path: &str,
    rid: Option<Uuid>,
) -> Result<PathBuf, ApiError> {
    let norm = normalize_workspace_rel_path(rel_path)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let canon_root = std::fs::canonicalize(root).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: root.to_string_lossy().to_string(),
                reason: format!("workspace root unavailable: {e}"),
            }),
            rid,
        )
    })?;
    let candidate = canon_root.join(&norm);
    // Walk up to the deepest existing ancestor to prevent symlink escapes on both reads and new-file writes.
    let mut probe = candidate.as_path();
    let mut missing_suffix = Vec::new();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            break;
        };
        missing_suffix.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent;
    }
    let canon_ancestor = std::fs::canonicalize(probe).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: norm.clone(),
                reason: format!("failed to canonicalize path ancestor: {e}"),
            }),
            rid,
        )
    })?;
    if !canon_ancestor.starts_with(&canon_root) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: norm,
                reason: "resolved path escapes workspace root (symlink rejected)".to_string(),
            }),
            rid,
        ));
    }
    let mut resolved = canon_ancestor;
    for part in missing_suffix.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

async fn authorize_fs_capability(
    state: &AppState,
    task_id: TaskId,
    rel_path: &str,
    write: bool,
    now: OffsetDateTime,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    let grants = state
        .store
        .list_capability_grants(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let cap_path = format!("/{rel_path}");
    let required = if write {
        Capability::fs_write(cap_path, WildcardPolicy::Deny)
    } else {
        Capability::fs_read(cap_path, WildcardPolicy::Deny)
    }
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    match grants.authorize(&required, now) {
        AuthorizationDecision::Allowed { .. } => Ok(()),
        AuthorizationDecision::Denied { reason, .. } => Err(ApiError::from_state(
            StateError::Core(CoreError::CapabilityDenied { reason }),
            rid,
        )),
    }
}

/// `POST /v1/workspaces`
pub async fn register_workspace(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RegisterWorkspaceRequest>,
) -> Result<(StatusCode, Json<WorkspaceDto>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidInput {
                reason: "workspace name must not be empty".to_string(),
            }),
            rid,
        ));
    }
    let root_raw = req.root_path.trim();
    if root_raw.is_empty() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: req.root_path,
                reason: "root_path must not be empty".to_string(),
            }),
            rid,
        ));
    }
    let canon_root = std::fs::canonicalize(root_raw).map_err(|e| {
        ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: root_raw.to_string(),
                reason: format!("root_path does not exist or cannot be accessed: {e}"),
            }),
            rid,
        )
    })?;
    if !canon_root.is_dir() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkspacePathInvalid {
                path: root_raw.to_string(),
                reason: "root_path must be a directory".to_string(),
            }),
            rid,
        ));
    }
    let stored = state
        .store
        .register_workspace(RegisterWorkspaceParams {
            workspace_id: WorkspaceId::from_uuid(Uuid::new_v4()),
            tenant_id: principal.tenant_id.clone(),
            project_id: req.project_id,
            name,
            root_path: canon_root.to_string_lossy().to_string(),
            enforcement_policy: req.enforcement_policy,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(ws_to_dto(stored))))
}

/// `GET /v1/workspaces`
pub async fn list_workspaces(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListWorkspacesResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let list = state
        .store
        .list_workspaces_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListWorkspacesResponse {
        workspaces: list.into_iter().map(ws_to_dto).collect(),
    }))
}

/// `GET /v1/workspaces/{workspace_id}/files`
pub async fn list_workspace_files(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_ws_id): Path<String>,
) -> Result<Json<ListWorkspaceFilesResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let workspace_id = parse_workspace_id(&raw_ws_id, rid)?;
    let _ws = state
        .store
        .get_workspace(&principal.tenant_id, workspace_id)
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
    let files = state
        .store
        .list_workspace_files(&principal.tenant_id, workspace_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListWorkspaceFilesResponse {
        workspace_id,
        files: files.into_iter().map(ws_file_to_dto).collect(),
    }))
}

/// `GET /v1/workspaces/{workspace_id}/leases`
pub async fn list_workspace_leases(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_ws_id): Path<String>,
) -> Result<Json<ListWorkspaceLeasesResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let workspace_id = parse_workspace_id(&raw_ws_id, rid)?;
    let _ws = state
        .store
        .get_workspace(&principal.tenant_id, workspace_id)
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
    let now = OffsetDateTime::now_utc();
    let _ = state.store.reap_expired_and_dead_leases(now).await;
    let prefix = format!("workspace:{workspace_id}:");
    let raw_leases = state
        .store
        .list_leases()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut leases = Vec::new();
    for l in raw_leases {
        if !l.resource_key.starts_with(&prefix) || l.expires_at <= now {
            continue;
        }
        // Double-check holder task belongs to the caller's tenant (MED-1).
        if let Ok(Some(holder)) = state.store.get_task_tenant(l.holder_task_id).await {
            if holder != principal.tenant_id {
                continue;
            }
        }
        leases.push(super::coord::lease_to_dto(l));
    }
    Ok(Json(ListWorkspaceLeasesResponse {
        workspace_id,
        leases,
    }))
}

/// `POST /v1/workspaces/{workspace_id}/read`
pub async fn read_workspace_file(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_ws_id): Path<String>,
    Json(req): Json<WorkspaceReadRequest>,
) -> Result<Json<WorkspaceReadResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let workspace_id = parse_workspace_id(&raw_ws_id, rid)?;
    let task_id = extract_task_header(&headers, rid)?;
    let attempt_epoch = match req.attempt_epoch {
        Some(ep) => ep,
        None => extract_epoch_header(&headers, rid)?,
    };
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;

    let ws_lock = workspace_mutex(workspace_id);
    let _read_guard = ws_lock.lock().await;

    let ws = state
        .store
        .get_workspace(&principal.tenant_id, workspace_id)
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
    if task.record.state == TaskState::Quarantined {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TaskQuarantined {
                task_id,
                reason: task
                    .record
                    .last_transition_reason
                    .unwrap_or_else(|| "task is quarantined".to_string()),
            }),
            rid,
        ));
    }

    let rel_path = normalize_workspace_rel_path(&req.rel_path)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    enforce_bound_card_workspace_policy(
        &state,
        &principal.tenant_id,
        task_id,
        workspace_id,
        None,
        rid,
    )
    .await?;
    authorize_fs_capability(&state, task_id, &rel_path, false, now, rid).await?;

    let full_path = resolve_confined_path(FsPath::new(&ws.root_path), &rel_path, rid)?;
    let files = state
        .store
        .list_workspace_files(&principal.tenant_id, workspace_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let tracked = files.into_iter().find(|f| f.rel_path == rel_path);
    let file_version = tracked.as_ref().map(|f| f.file_version).unwrap_or(0);

    let (exists, content_sha256, byte_len, content_base64, content_text) = if full_path.is_file() {
        let bytes = std::fs::read(&full_path).map_err(|e| {
            ApiError::from_state(
                StateError::Core(CoreError::WorkspacePathInvalid {
                    path: rel_path.clone(),
                    reason: format!("failed to read file: {e}"),
                }),
                rid,
            )
        })?;
        let digest = ContentDigest::new(sha256_hex(&bytes))
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let text = String::from_utf8(bytes.clone()).ok();
        (true, Some(digest), bytes.len() as u64, Some(b64), text)
    } else {
        (false, tracked.map(|f| f.content_sha256), 0, None, None)
    };

    state
        .store
        .record_workspace_read(RecordWorkspaceReadParams {
            tenant_id: principal.tenant_id.clone(),
            workspace_id,
            task_id,
            attempt_epoch,
            rel_path: rel_path.clone(),
            observed_version: file_version,
            observed_sha256: content_sha256.clone(),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(WorkspaceReadResponse {
        workspace_id,
        rel_path,
        file_version,
        exists,
        content_sha256,
        byte_len,
        content_base64,
        content_text,
    }))
}

async fn enforce_bound_card_workspace_policy(
    state: &AppState,
    tenant_id: &orbit_core::TenantId,
    task_id: TaskId,
    workspace_id: WorkspaceId,
    commit_tier: Option<orbit_core::SandboxEnforcementTier>,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    let events = state
        .store
        .list_events_for_task(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let Some(ev) = events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::WorkerCardCompiledToTask)
    else {
        return Ok(());
    };
    let detail: serde_json::Value = serde_json::from_str(&ev.detail_json)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
    let Some(card_id_str) = detail.get("card_id").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    let Ok(u) = Uuid::parse_str(card_id_str) else {
        return Ok(());
    };
    let Some(card) = state
        .store
        .get_worker_card_by_id(tenant_id, orbit_core::WorkerCardId::from_uuid(u))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    else {
        return Ok(());
    };
    // CodeRabbit #1: Enforce the bound card's sandbox_enforcement_policy on commits.
    if let Some(tier) = commit_tier {
        check_enforcement_tier(card.compiled_policy.sandbox_policy, tier)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    // CodeRabbit #11: When mounts pin explicit workspace_id values, reject other workspaces.
    let explicit_ws: Vec<WorkspaceId> = card
        .manifest
        .workspace_mounts
        .iter()
        .filter_map(|m| m.workspace_id)
        .collect();
    if !explicit_ws.is_empty() && !explicit_ws.contains(&workspace_id) {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkerCardPolicyViolation {
                reason: format!(
                    "workspace '{workspace_id}' is not permitted by worker card '{}' mounts",
                    card.slug
                ),
            }),
            rid,
        ));
    }
    Ok(())
}

/// `POST /v1/workspaces/{workspace_id}/commit`
pub async fn commit_workspace_patch(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_ws_id): Path<String>,
    Json(req): Json<WorkspaceCommitRequest>,
) -> Result<(StatusCode, Json<WorkspaceCommitResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let workspace_id = parse_workspace_id(&raw_ws_id, rid)?;
    let task_id = extract_task_header(&headers, rid)?;
    let attempt_epoch = if headers.contains_key("x-orbit-attempt-epoch") {
        let header_epoch = extract_epoch_header(&headers, rid)?;
        if header_epoch != req.attempt_epoch {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::InvalidEpoch {
                    expected: header_epoch,
                    presented: req.attempt_epoch,
                }),
                rid,
            ));
        }
        header_epoch
    } else {
        req.attempt_epoch
    };
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    if let Some(reason) = state.ops.drain_mode_reason() {
        return Err(ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiErrorResponse::new("PLATFORM_DRAIN_MODE", reason, true, rid),
        });
    }

    let ws_lock = workspace_mutex(workspace_id);
    let _guard = ws_lock.lock().await;

    let ws = state
        .store
        .get_workspace(&principal.tenant_id, workspace_id)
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
    check_enforcement_tier(ws.enforcement_policy, req.sandbox_enforcement_tier)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    enforce_bound_card_workspace_policy(
        &state,
        &principal.tenant_id,
        task_id,
        workspace_id,
        Some(req.sandbox_enforcement_tier),
        rid,
    )
    .await?;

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
    if task.record.state == TaskState::Quarantined {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TaskQuarantined {
                task_id,
                reason: task
                    .record
                    .last_transition_reason
                    .unwrap_or_else(|| "task is quarantined".to_string()),
            }),
            rid,
        ));
    }
    if task.record.state != TaskState::Running {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::InvalidTransition {
                from: task.record.state,
                to: TaskState::Running,
                reason: "workspace commit requires task to be in RUNNING state".to_string(),
            }),
            rid,
        ));
    }
    if matches!(
        task.taint_state,
        TaintState::Tainted { .. } | TaintState::TaintedConfidential { .. }
    ) {
        let reason = format!(
            "tainted task attempted workspace commit under {:?}",
            task.taint_state
        );
        let _ = state
            .store
            .quarantine_task_atomic(&principal.tenant_id, task_id, &reason, now)
            .await;
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TaskQuarantined { task_id, reason }),
            rid,
        ));
    }

    enum DiskAction {
        Write(Vec<u8>),
        Skip,
        Delete,
    }

    // Validate all paths, capabilities, and payload digests before touching DB or disk.
    let mut normalized_ops = Vec::with_capacity(req.ops.len());
    let mut disk_actions: Vec<(PathBuf, DiskAction)> = Vec::with_capacity(req.ops.len());
    for op in req.ops {
        let norm = normalize_workspace_rel_path(op.rel_path())
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        authorize_fs_capability(&state, task_id, &norm, true, now, rid).await?;
        let target_path = resolve_confined_path(FsPath::new(&ws.root_path), &norm, rid)?;
        match op {
            WorkspacePatchOp::Upsert {
                content_sha256,
                byte_len,
                content_base64,
                ..
            } => {
                let action = match content_base64 {
                    Some(ref b64) => {
                        let decoded = base64::engine::general_purpose::STANDARD
                            .decode(b64)
                            .map_err(|e| {
                                ApiError::from_state(
                                    StateError::Core(CoreError::InvalidInput {
                                        reason: format!("invalid content_base64 for '{norm}': {e}"),
                                    }),
                                    rid,
                                )
                            })?;
                        let actual_sha = sha256_hex(&decoded);
                        if actual_sha != content_sha256.as_str() || decoded.len() as u64 != byte_len
                        {
                            return Err(ApiError::from_state(
                                StateError::Core(CoreError::InvalidInput {
                                    reason: format!("content digest/length mismatch for '{norm}'"),
                                }),
                                rid,
                            ));
                        }
                        DiskAction::Write(decoded)
                    }
                    None => DiskAction::Skip,
                };
                disk_actions.push((target_path, action));
                normalized_ops.push(WorkspacePatchOp::Upsert {
                    rel_path: norm,
                    content_sha256,
                    byte_len,
                    content_base64,
                });
            }
            WorkspacePatchOp::Delete { .. } => {
                disk_actions.push((target_path, DiskAction::Delete));
                normalized_ops.push(WorkspacePatchOp::Delete { rel_path: norm });
            }
        }
    }

    let diff_artifact_ref = match req.diff_text {
        Some(ref diff) if !diff.is_empty() => {
            let pref = state
                .artifacts
                .put_bytes(diff.as_bytes())
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            match pref {
                orbit_core::PayloadRef::Blob { digest, .. } => Some(digest.to_string()),
                orbit_core::PayloadRef::Inline { body, .. } => Some(sha256_hex(body.as_bytes())),
            }
        }
        _ => None,
    };

    // Snapshot pre-commit canonical bytes + versions BEFORE applying DB/disk mutations (F1.3 Lancet lineage).
    let pre_files_map: std::collections::BTreeMap<String, StoredWorkspaceFile> = state
        .store
        .list_workspace_files(&principal.tenant_id, workspace_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|f| (f.rel_path.clone(), f))
        .collect();
    type PreSnapshotRow = (
        String,
        String,
        u64,
        Option<ContentDigest>,
        Option<String>,
        Option<ContentDigest>,
    );
    let mut pre_snapshots: Vec<PreSnapshotRow> = Vec::with_capacity(normalized_ops.len());
    for (op, (target_path, _)) in normalized_ops.iter().zip(disk_actions.iter()) {
        let rel = op.rel_path().to_string();
        let op_kind = match op {
            WorkspacePatchOp::Upsert { .. } => "upsert",
            WorkspacePatchOp::Delete { .. } => "delete",
        }
        .to_string();
        let pre_version = pre_files_map.get(&rel).map(|f| f.file_version).unwrap_or(0);
        let (pre_sha, pre_art) = if pre_version > 0 && target_path.is_file() {
            match std::fs::read(target_path) {
                Ok(pre_bytes) => {
                    let sha = ContentDigest::new(sha256_hex(&pre_bytes))
                        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
                    let pref = state
                        .artifacts
                        .put_bytes(&pre_bytes)
                        .await
                        .map_err(|e| ApiError::from_state(e, rid))?;
                    let art_ref = match pref {
                        orbit_core::PayloadRef::Blob { digest, .. } => Some(digest.to_string()),
                        orbit_core::PayloadRef::Inline { .. } => None,
                    };
                    (Some(sha), art_ref)
                }
                Err(_) => (
                    pre_files_map.get(&rel).map(|f| f.content_sha256.clone()),
                    None,
                ),
            }
        } else {
            (None, None)
        };
        let post_sha = match op {
            WorkspacePatchOp::Upsert { content_sha256, .. } => Some(content_sha256.clone()),
            WorkspacePatchOp::Delete { .. } => None,
        };
        pre_snapshots.push((rel, op_kind, pre_version, pre_sha, pre_art, post_sha));
    }

    let outcome = state
        .store
        .commit_workspace_patch_atomic(CommitWorkspacePatchParams {
            commit_id: Uuid::new_v4(),
            tenant_id: principal.tenant_id.clone(),
            workspace_id,
            task_id,
            attempt_epoch,
            sandbox_enforcement_tier: req.sandbox_enforcement_tier,
            ops: normalized_ops,
            base_tree_sha: req.base_tree_sha,
            post_tree_sha: req.post_tree_sha,
            diff_artifact_ref,
            reservation_ttl_secs: req
                .reservation_ttl_secs
                .unwrap_or(DEFAULT_WORKSPACE_RESERVATION_TTL_SECS),
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    match outcome {
        CommitWorkspacePatchOutcome::Applied {
            commit,
            updated_files,
        } => {
            // Stage canonical disk mutations atomically via temp-file + backup rollback (HIGH-2)
            // so a partial disk error never leaves canonical files silently diverged from DB.
            let mut staged_backups: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
            for (target_path, action) in disk_actions {
                let prev = if target_path.is_file() {
                    std::fs::read(&target_path).ok()
                } else {
                    None
                };
                match action {
                    DiskAction::Write(bytes) => {
                        state
                            .artifacts
                            .put_bytes(&bytes)
                            .await
                            .map_err(|e| ApiError::from_state(e, rid))?;
                        if let Some(parent) = target_path.parent() {
                            if let Err(e) = std::fs::create_dir_all(parent) {
                                rollback_disk_backups(&staged_backups);
                                return Err(ApiError::from_state(
                                    StateError::Core(CoreError::WorkspacePathInvalid {
                                        path: target_path.to_string_lossy().to_string(),
                                        reason: format!("failed to create parent directory: {e}"),
                                    }),
                                    rid,
                                ));
                            }
                        }
                        let tmp_path = target_path.with_file_name(format!(
                            ".orbit-tmp-{}-{}",
                            commit.commit_id,
                            target_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("file")
                        ));
                        let write_res = std::fs::write(&tmp_path, &bytes)
                            .and_then(|_| std::fs::rename(&tmp_path, &target_path));
                        if let Err(e) = write_res {
                            let _ = std::fs::remove_file(&tmp_path);
                            rollback_disk_backups(&staged_backups);
                            return Err(ApiError::from_state(
                                StateError::Core(CoreError::WorkspacePathInvalid {
                                    path: target_path.to_string_lossy().to_string(),
                                    reason: format!("failed to write canonical file: {e}"),
                                }),
                                rid,
                            ));
                        }
                        staged_backups.push((target_path, prev));
                    }
                    DiskAction::Delete if target_path.exists() && target_path.is_file() => {
                        if let Err(e) = std::fs::remove_file(&target_path) {
                            rollback_disk_backups(&staged_backups);
                            return Err(ApiError::from_state(
                                StateError::Core(CoreError::WorkspacePathInvalid {
                                    path: target_path.to_string_lossy().to_string(),
                                    reason: format!("failed to delete canonical file: {e}"),
                                }),
                                rid,
                            ));
                        }
                        staged_backups.push((target_path, prev));
                    }
                    DiskAction::Delete | DiskAction::Skip => {}
                }
            }
            // Record F1.3 per-file pre/post lineage deltas for Lancet selective revert.
            let post_map: std::collections::BTreeMap<String, u64> = updated_files
                .iter()
                .map(|f| (f.rel_path.clone(), f.file_version))
                .collect();
            let deltas: Vec<orbit_core::WorkspaceCommitFileDelta> = pre_snapshots
                .into_iter()
                .map(
                    |(
                        rel_path,
                        op_kind,
                        pre_version,
                        pre_sha256,
                        pre_artifact_ref,
                        post_sha256,
                    )| {
                        let post_version = post_map
                            .get(&rel_path)
                            .copied()
                            .unwrap_or(pre_version.saturating_add(1));
                        orbit_core::WorkspaceCommitFileDelta {
                            commit_id: commit.commit_id.to_string(),
                            task_id,
                            rel_path,
                            pre_version,
                            pre_sha256,
                            pre_artifact_ref,
                            post_version,
                            post_sha256,
                            op_kind,
                        }
                    },
                )
                .collect();
            if !deltas.is_empty() {
                state
                    .store
                    .record_workspace_commit_files(&principal.tenant_id, workspace_id, &deltas, now)
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
            }
            Ok((
                StatusCode::OK,
                Json(WorkspaceCommitResponse {
                    commit_id: commit.commit_id,
                    workspace_id,
                    task_id,
                    attempt_epoch,
                    status: commit.status,
                    sandbox_enforcement_tier: commit.sandbox_enforcement_tier,
                    base_tree_sha: commit.base_tree_sha,
                    post_tree_sha: commit.post_tree_sha,
                    diff_artifact_ref: commit.diff_artifact_ref,
                    updated_files: updated_files.into_iter().map(ws_file_to_dto).collect(),
                    conflicts: Vec::new(),
                    current_files: Vec::new(),
                    granted_reservation_keys: Vec::new(),
                    reservation_expires_at: None,
                }),
            ))
        }
        CommitWorkspacePatchOutcome::Conflicted {
            commit,
            conflicts,
            current_files,
            granted_reservation_keys,
            reservation_expires_at,
        } => Ok((
            StatusCode::CONFLICT,
            Json(WorkspaceCommitResponse {
                commit_id: commit.commit_id,
                workspace_id,
                task_id,
                attempt_epoch,
                status: commit.status,
                sandbox_enforcement_tier: commit.sandbox_enforcement_tier,
                base_tree_sha: commit.base_tree_sha,
                post_tree_sha: commit.post_tree_sha,
                diff_artifact_ref: commit.diff_artifact_ref,
                updated_files: Vec::new(),
                conflicts,
                current_files: current_files.into_iter().map(ws_file_to_dto).collect(),
                granted_reservation_keys,
                reservation_expires_at,
            }),
        )),
    }
}

/// `POST /v1/tasks/{task_id}/quarantine`
pub async fn quarantine_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_task_id): Path<String>,
    Json(req): Json<QuarantineTaskRequest>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let task_id = ensure_task_in_tenant(&state, &principal, &raw_task_id, rid).await?;
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let reason = if req.reason.trim().is_empty() {
        "quarantined by operator".to_string()
    } else {
        req.reason.trim().to_string()
    };
    let task = state
        .store
        .quarantine_task_atomic(&principal.tenant_id, task_id, &reason, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(stored_task_to_dto(task)))
}

/// `POST /v1/tasks/{task_id}/quarantine/clear`
pub async fn clear_task_quarantine(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(raw_task_id): Path<String>,
    _body: Option<Json<ClearQuarantineRequest>>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let task_id = ensure_task_in_tenant(&state, &principal, &raw_task_id, rid).await?;
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let task = state
        .store
        .clear_task_quarantine_atomic(&principal.tenant_id, task_id, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state.supervisor.notify_work();
    Ok(Json(stored_task_to_dto(task)))
}
