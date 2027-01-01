//! HTTP control plane coord handlers.

use super::*;

pub(super) fn stored_worker_to_dto(w: orbit_state::StoredWorker) -> WorkerDto {
    let status = if w.draining && w.status != "offline" && w.status != "stopped" {
        WorkerStatus::Draining
    } else {
        match w.status.as_str() {
            "unhealthy" => WorkerStatus::Unhealthy,
            "draining" => WorkerStatus::Draining,
            "stopped" | "offline" => WorkerStatus::Stopped,
            _ => WorkerStatus::Healthy,
        }
    };
    WorkerDto {
        worker_id: w.worker_id,
        runtime: w.runtime,
        pid: w.pid,
        status,
        capabilities_tags: w.capabilities_tags,
        last_heartbeat_at: w.last_heartbeat_at,
        is_remote: w.is_remote,
        hostname: w.hostname,
        labels: w.labels,
        max_concurrency: w.max_concurrency,
        active_tasks: w.active_tasks,
        cpu_load_pct: w.cpu_load_pct,
        memory_rss_bytes: w.memory_rss_bytes,
        draining: w.draining,
    }
}

/// `GET /v1/workers`
pub async fn list_workers(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListWorkersResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let workers = state
        .store
        .list_workers()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListWorkersResponse {
        workers: workers.into_iter().map(stored_worker_to_dto).collect(),
    }))
}

/// `POST /v1/workers/{worker_id}/drain`
pub async fn drain_worker(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(worker_id): Path<Uuid>,
    body: Option<Json<orbit_protocol::DrainWorkerRequest>>,
) -> Result<Json<WorkerDto>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageWorker)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let draining = body.map(|b| b.0.draining).unwrap_or(true);
    state
        .supervisor
        .drain_worker(worker_id, draining)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let worker = state
        .store
        .list_workers()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .find(|w| w.worker_id == worker_id)
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("worker {worker_id} not found")),
                rid,
            )
        })?;
    Ok(Json(stored_worker_to_dto(worker)))
}

/// `POST /v1/barriers` — Creates a fan-out / fan-in quorum barrier owned by a running task.
pub async fn create_barrier(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateBarrierRequest>,
) -> Result<(StatusCode, Json<BarrierResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let owner_task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        owner_task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let owner_epoch = extract_epoch_header(&headers, rid)?;

    let barrier = state
        .store
        .create_barrier(CreateBarrierParams {
            barrier_id: BarrierId::from_uuid(Uuid::new_v4()),
            owner_task_id,
            owner_epoch,
            barrier_key: req.barrier_key,
            watched_task_ids: req.watched_task_ids,
            quorum_count: req.quorum_count,
            on_timeout: req.on_timeout,
            timeout_at: req.timeout_at,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(barrier_to_dto(barrier))))
}

/// `GET /v1/barriers/{barrier_id}` — Fetch quorum barrier status and results.
pub async fn get_barrier(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(barrier_id): Path<Uuid>,
) -> Result<Json<BarrierResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let bid = BarrierId::from_uuid(barrier_id);
    let barrier = state
        .store
        .get_barrier(bid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::BarrierNotFound { barrier_id: bid }),
                rid,
            )
        })?;
    require_workflow_access(
        &state,
        &principal,
        barrier.workflow_id,
        AuthAction::ReadState,
        rid,
    )
    .await?;
    Ok(Json(barrier_to_dto(barrier)))
}

#[derive(serde::Deserialize, Default)]
pub struct ListStateQuery {
    pub scope_kind: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(serde::Deserialize, Default)]
pub struct ListConflictsQuery {
    pub workflow_id: Option<Uuid>,
    pub scope_kind: Option<String>,
    pub scope_id: Option<String>,
    pub key: Option<String>,
}

pub(super) fn state_entry_to_dto(e: StoredStateEntry) -> StateEntryResponse {
    StateEntryResponse {
        scope: e.scope,
        scope_id: e.scope_id,
        key: e.key,
        version: e.version,
        value: e.value,
        acl: e.acl,
        conflict_policy: e.conflict_policy,
        taint_state: e.taint_state,
        offloaded: e.offloaded,
        payload_ref: e.payload_ref,
        expires_at: e.expires_at,
        updated_by_task_id: e.updated_by_task_id,
        updated_at: e.updated_at,
        summary: e.summary,
        tags: e.tags,
    }
}

pub(super) fn lease_to_dto(l: StoredLease) -> LeaseResponse {
    LeaseResponse {
        resource_key: l.resource_key,
        workflow_id: l.workflow_id,
        holder_task_id: l.holder_task_id,
        attempt_epoch: l.attempt_epoch,
        fencing_token: l.fencing_token,
        acquired_at: l.acquired_at,
        expires_at: l.expires_at,
    }
}

/// `GET /v1/state` — List versioned blackboard keys.
pub(crate) async fn resolve_project_memory_prefix(
    state: &AppState,
    principal: &AuthPrincipal,
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<Option<String>, ApiError> {
    let header_proj = headers
        .get("x-orbit-project")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let locked_proj = if principal.auth_method != orbit_core::AuthMethod::Local {
        principal.project_id.as_ref().map(|p| p.as_str())
    } else {
        None
    };

    if let Some(locked_pid) = locked_proj {
        let locked = state
            .store
            .get_tenant_project(&principal.tenant_id, locked_pid)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(
                    StateError::Core(CoreError::ProjectNotFound {
                        project_ref: locked_pid.to_string(),
                    }),
                    rid,
                )
            })?;
        if let Some(req_proj) = header_proj {
            if req_proj != locked.project_id && req_proj != locked.slug {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::PermissionDenied {
                        action: format!(
                            "api_key_project_mismatch: key is pinned to project '{}'",
                            locked.slug
                        ),
                    }),
                    rid,
                ));
            }
        }
        return Ok(Some(format!("proj:{}:", locked.slug)));
    }

    if let Some(req_proj) = header_proj {
        let proj = state
            .store
            .get_tenant_project(&principal.tenant_id, req_proj)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(
                    StateError::Core(CoreError::ProjectNotFound {
                        project_ref: req_proj.to_string(),
                    }),
                    rid,
                )
            })?;
        return Ok(Some(format!("proj:{}:", proj.slug)));
    }

    Ok(None)
}

pub(crate) fn apply_project_key_prefix(prefix: Option<&str>, key: &str) -> String {
    match prefix {
        Some(p) if !key.starts_with(p) => format!("{p}{key}"),
        _ => key.to_string(),
    }
}

/// Normalizes `scope_id` for `StateScope::SharedProject` when a project context is active
/// so agent blackboard calls share the exact same tenant-isolated storage seam as
/// `/v1/tenants/{tenant_id}/projects/{project_id}/memory` (`CR-01`).
pub(crate) fn normalize_shared_project_scope_id(
    scope: StateScope,
    scope_id: String,
    prefix: Option<&str>,
    tenant_id: &TenantId,
) -> String {
    if scope == StateScope::SharedProject && prefix.is_some() {
        tenant_id.as_str().to_string()
    } else {
        scope_id
    }
}

pub(crate) fn strip_project_key_prefix(prefix: Option<&str>, key: &str) -> Option<String> {
    match prefix {
        Some(p) => key.strip_prefix(p).map(ToString::to_string),
        None => {
            if key.starts_with("proj:") {
                None
            } else {
                Some(key.to_string())
            }
        }
    }
}

pub async fn list_shared_state(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ListStateQuery>,
) -> Result<Json<Vec<StateSummaryDto>>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let prefix = resolve_project_memory_prefix(&state, &principal, &headers, rid).await?;
    let scope = q
        .scope_kind
        .as_deref()
        .map(StateScope::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let effective_scope_id = match (scope, q.scope_id) {
        (Some(s), Some(sid)) => Some(normalize_shared_project_scope_id(
            s,
            sid,
            prefix.as_deref(),
            &principal.tenant_id,
        )),
        (Some(StateScope::SharedProject), None) if prefix.is_some() => {
            Some(principal.tenant_id.as_str().to_string())
        }
        (_, sid) => sid,
    };
    let rows = state
        .store
        .list_shared_state_for_tenant(
            &principal.tenant_id,
            scope,
            effective_scope_id,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|r| {
                let visible_key = strip_project_key_prefix(prefix.as_deref(), &r.key)?;
                Some(StateSummaryDto {
                    scope: r.scope,
                    scope_id: r.scope_id,
                    key: visible_key,
                    version: r.version,
                    conflict_policy: r.conflict_policy,
                    offloaded: r.offloaded,
                    expires_at: r.expires_at,
                    updated_at: r.updated_at,
                    summary: r.summary,
                    tags: r.tags,
                })
            })
            .collect(),
    ))
}

/// `POST /v1/state/search` — Full-text shared-memory search with 1-level progressive disclosure,
/// ACL zero-leakage filtering, and monotonic taint propagation.
pub async fn search_shared_state(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SearchStateRequest>,
) -> Result<Json<SearchStateResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let prefix = resolve_project_memory_prefix(&state, &principal, &headers, rid).await?;

    let scope_kind = req
        .scope_kind
        .as_deref()
        .map(StateScope::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let caller = if let Some(ref raw_tid) = req.task_id {
        let tid_uuid = Uuid::parse_str(raw_tid).map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: format!("invalid task_id '{raw_tid}'"),
                }),
                rid,
            )
        })?;
        let tid = TaskId::from_uuid(tid_uuid);
        require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
        let epoch = match req.attempt_epoch {
            Some(ep) => Some(AttemptEpoch::new(ep)),
            None if headers.contains_key("x-orbit-attempt-epoch") => {
                Some(extract_epoch_header(&headers, rid)?)
            }
            None => None,
        };
        StateCallerContext {
            task_id: Some(tid),
            attempt_epoch: epoch,
            principals: Vec::new(),
        }
    } else if headers.contains_key("x-orbit-task-id") {
        let tid = extract_task_header(&headers, rid)?;
        require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
        let epoch = if headers.contains_key("x-orbit-attempt-epoch") {
            Some(extract_epoch_header(&headers, rid)?)
        } else {
            None
        };
        StateCallerContext {
            task_id: Some(tid),
            attempt_epoch: epoch,
            principals: Vec::new(),
        }
    } else {
        StateCallerContext {
            task_id: None,
            attempt_epoch: None,
            principals: vec!["operator".to_string(), principal.subject.clone()],
        }
    };

    let now = OffsetDateTime::now_utc();
    let hydrate_k = req
        .hydrate_top_k
        .unwrap_or(0)
        .min(orbit_core::MAX_STATE_HYDRATE_TOP_K);
    let max_hydrated_bytes = req
        .max_hydrated_bytes
        .unwrap_or(orbit_core::DEFAULT_STATE_HYDRATE_BYTES)
        .clamp(64, orbit_core::MAX_STATE_HYDRATE_BYTES);
    let effective_scope_id = match (scope_kind, req.scope_id) {
        (Some(s), Some(sid)) => Some(normalize_shared_project_scope_id(
            s,
            sid,
            prefix.as_deref(),
            &principal.tenant_id,
        )),
        (Some(StateScope::SharedProject), None) if prefix.is_some() => {
            Some(principal.tenant_id.as_str().to_string())
        }
        (_, sid) => sid,
    };
    let res = state
        .store
        .search_shared_state(SearchSharedStateParams {
            tenant_id: principal.tenant_id.clone(),
            query: req.query,
            scope_kind,
            scope_id: effective_scope_id,
            tags: req.tags,
            limit: req.limit.unwrap_or(orbit_core::DEFAULT_STATE_SEARCH_LIMIT),
            include_snippet: req.include_snippet.unwrap_or(true),
            include_expired: false,
            hydrate_top_k: req.hydrate_top_k,
            max_hydrated_bytes: req.max_hydrated_bytes,
            query_embedding: req.query_embedding,
            rrf_k: req.rrf_k,
            caller,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let task_taint = res
        .task_taint
        .map(|t| serde_json::to_value(t).unwrap_or(serde_json::Value::Null));
    let mut hits = Vec::with_capacity(res.hits.len());
    for (idx, h) in res.hits.into_iter().enumerate() {
        let Some(visible_key) = strip_project_key_prefix(prefix.as_deref(), &h.key) else {
            continue;
        };
        let mut hydrated_value = h.hydrated_value;
        let mut hydrated_truncated = h.hydrated_truncated;
        if idx < hydrate_k && hydrated_value.is_none() {
            if let Some(ref art_uri) = h.artifact_ref {
                if let Some(hex_digest) = art_uri.strip_prefix("orbit://artifact/") {
                    if let Ok(digest) = ContentDigest::new(hex_digest.to_string()) {
                        let pref = orbit_core::PayloadRef::Blob {
                            digest,
                            media_type: "application/json".to_string(),
                            byte_len: h.byte_len as u64,
                        };
                        if let Ok(bytes) = state.artifacts.get_bytes(&pref).await {
                            let text = String::from_utf8_lossy(&bytes);
                            let (val, trunc) = orbit_core::build_hydrated_state_preview(
                                &text,
                                max_hydrated_bytes,
                                Some(art_uri.as_str()),
                            );
                            hydrated_value = Some(val);
                            hydrated_truncated = trunc;
                        }
                    }
                }
            }
        }
        hits.push(StateSearchHitDto {
            scope_kind: h.scope.as_str().to_string(),
            scope_id: h.scope_id,
            key: visible_key,
            version: h.version,
            summary: h.summary,
            tags: h.tags,
            snippet: h.snippet,
            score: h.score,
            byte_len: h.byte_len,
            artifact_ref: h.artifact_ref,
            taint_state: serde_json::to_value(h.taint_state).unwrap_or(serde_json::Value::Null),
            updated_at: h
                .updated_at
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
            hydrated_value,
            hydrated_truncated,
            vector_score: h.vector_score,
            match_mode: h.match_mode,
        });
    }

    let visible_total = hits.len();
    Ok(Json(SearchStateResponse {
        query: res.query,
        total_hits: visible_total,
        task_taint,
        hits,
    }))
}

/// `GET /v1/state/{scope_kind}/{scope_id}/{key}` — Read versioned blackboard entry (propagating taint).
pub async fn get_shared_state(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path((scope_kind, scope_id, key)): Path<(String, String, String)>,
) -> Result<Json<StateEntryResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let prefix = resolve_project_memory_prefix(&state, &principal, &headers, rid).await?;
    let stored_key = apply_project_key_prefix(prefix.as_deref(), &key);
    let scope = StateScope::parse(&scope_kind)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let effective_scope_id = normalize_shared_project_scope_id(
        scope,
        scope_id.clone(),
        prefix.as_deref(),
        &principal.tenant_id,
    );
    if scope == StateScope::Workflow {
        if let Ok(wf_uuid) = Uuid::parse_str(&effective_scope_id) {
            require_workflow_access(
                &state,
                &principal,
                WorkflowId::from_uuid(wf_uuid),
                AuthAction::ReadState,
                rid,
            )
            .await?;
        }
    }
    let caller = extract_optional_task_caller(&headers, rid)?;
    let entry = state
        .store
        .read_shared_state(ReadStateParams {
            scope,
            scope_id: effective_scope_id,
            key: stored_key,
            tenant_id: Some(principal.tenant_id.clone()),
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::StateNotFound {
                    scope: format!("{}.{scope_id}", scope.as_str()),
                    key: key.clone(),
                }),
                rid,
            )
        })?;
    let mut dto = state_entry_to_dto(entry);
    if let Some(visible_key) = strip_project_key_prefix(prefix.as_deref(), &dto.key) {
        dto.key = visible_key;
    }
    Ok(Json(dto))
}

/// `PUT /v1/state/{scope_kind}/{scope_id}/{key}` — CAS / conflict-policy blackboard write.
pub async fn put_shared_state(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path((scope_kind, scope_id, key)): Path<(String, String, String)>,
    Json(req): Json<PutStateRequest>,
) -> Result<Json<StateEntryResponse>, ApiError> {
    let rid = req_id(&headers);
    let prefix = resolve_project_memory_prefix(&state, &principal, &headers, rid).await?;
    let stored_key = apply_project_key_prefix(prefix.as_deref(), &key);
    let scope = StateScope::parse(&scope_kind)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let effective_scope_id =
        normalize_shared_project_scope_id(scope, scope_id, prefix.as_deref(), &principal.tenant_id);
    let (tid, _epoch, caller) = extract_required_task_caller(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        tid,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let entry = state
        .store
        .write_shared_state(WriteStateParams {
            scope,
            scope_id: effective_scope_id,
            key: stored_key,
            value: req.value,
            expected_version: req.expected_version,
            conflict_policy: req.conflict_policy,
            acl: req.acl,
            base_value: req.base_value,
            ttl_seconds: req.ttl_seconds,
            summary: req.summary,
            tags: req.tags,
            embedding: req.embedding,
            embedding_model: req.embedding_model,
            tenant_id: Some(principal.tenant_id.clone()),
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut dto = state_entry_to_dto(entry);
    if let Some(visible_key) = strip_project_key_prefix(prefix.as_deref(), &dto.key) {
        dto.key = visible_key;
    }
    Ok(Json(dto))
}

/// `DELETE /v1/state/{scope_kind}/{scope_id}/{key}` — Fenced blackboard key deletion.
pub async fn delete_shared_state(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path((scope_kind, scope_id, key)): Path<(String, String, String)>,
    body: Option<Json<DeleteStateRequest>>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let prefix = resolve_project_memory_prefix(&state, &principal, &headers, rid).await?;
    let stored_key = apply_project_key_prefix(prefix.as_deref(), &key);
    let scope = StateScope::parse(&scope_kind)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let effective_scope_id =
        normalize_shared_project_scope_id(scope, scope_id, prefix.as_deref(), &principal.tenant_id);
    let (tid, _epoch, caller) = extract_required_task_caller(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        tid,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let expected_version = body.and_then(|Json(b)| b.expected_version);
    state
        .store
        .delete_shared_state(DeleteStateParams {
            scope,
            scope_id: effective_scope_id,
            key: stored_key,
            expected_version,
            tenant_id: Some(principal.tenant_id.clone()),
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/state/tx` — Atomic multi-key state transaction (`REQ-TXN-001`).
pub async fn commit_state_tx(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<StateTxRequest>,
) -> Result<Json<StateTxResponse>, ApiError> {
    let rid = req_id(&headers);
    let prefix = resolve_project_memory_prefix(&state, &principal, &headers, rid).await?;
    let (tid, _epoch, caller) = extract_required_task_caller(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        tid,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let operations = req
        .operations
        .into_iter()
        .map(|op| match op {
            StateTxOp::Put {
                scope,
                scope_id,
                key,
                value,
                expected_version,
                conflict_policy,
                acl,
                base_value,
                ttl_seconds,
                summary,
                tags,
            } => StateTxOperation::Put {
                scope,
                scope_id: normalize_shared_project_scope_id(
                    scope,
                    scope_id,
                    prefix.as_deref(),
                    &principal.tenant_id,
                ),
                key: apply_project_key_prefix(prefix.as_deref(), &key),
                value,
                expected_version,
                conflict_policy,
                acl,
                base_value,
                ttl_seconds,
                summary,
                tags,
            },
            StateTxOp::Delete {
                scope,
                scope_id,
                key,
                expected_version,
            } => StateTxOperation::Delete {
                scope,
                scope_id: normalize_shared_project_scope_id(
                    scope,
                    scope_id,
                    prefix.as_deref(),
                    &principal.tenant_id,
                ),
                key: apply_project_key_prefix(prefix.as_deref(), &key),
                expected_version,
            },
        })
        .collect();

    let res = state
        .store
        .commit_state_transaction(StateTxParams {
            operations,
            tenant_id: Some(principal.tenant_id.clone()),
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(StateTxResponse {
        results: res
            .results
            .into_iter()
            .map(|entry| {
                let mut dto = state_entry_to_dto(entry);
                if let Some(visible_key) = strip_project_key_prefix(prefix.as_deref(), &dto.key) {
                    dto.key = visible_key;
                }
                dto
            })
            .collect(),
        deleted_keys: res
            .deleted_keys
            .into_iter()
            .map(|k| strip_project_key_prefix(prefix.as_deref(), &k).unwrap_or(k))
            .collect(),
    }))
}

/// `GET /v1/state/conflicts` — Query recorded state conflict ledger entries.
pub async fn list_state_conflicts(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ListConflictsQuery>,
) -> Result<Json<Vec<StateConflictRecordDto>>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(wf) = q.workflow_id {
        require_workflow_access(
            &state,
            &principal,
            WorkflowId::from_uuid(wf),
            AuthAction::ReadState,
            rid,
        )
        .await?;
    }
    let scope = q
        .scope_kind
        .as_deref()
        .map(StateScope::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let rows = state
        .store
        .list_state_conflicts(
            q.workflow_id.map(WorkflowId::from_uuid),
            scope,
            q.scope_id,
            q.key,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(
        rows.into_iter()
            .map(|c| StateConflictRecordDto {
                conflict_id: c.conflict_id,
                workflow_id: c.workflow_id,
                task_id: c.task_id,
                attempt_epoch: c.attempt_epoch,
                scope: c.scope,
                scope_id: c.scope_id,
                key: c.key,
                policy: c.policy,
                expected_version: c.expected_version,
                current_version: c.current_version,
                resolution_status: c.resolution_status,
                detail: c.detail,
                created_at: c.created_at,
            })
            .collect(),
    ))
}

/// `POST /v1/leases/acquire` — Acquire an exclusive TTL resource lease (`REQ-TSK-007`).
pub async fn acquire_lease(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<AcquireLeaseRequest>,
) -> Result<Json<LeaseResponse>, ApiError> {
    let rid = req_id(&headers);
    let (task_id, attempt_epoch, _) = extract_required_task_caller(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let lease = state
        .store
        .acquire_lease(AcquireLeaseParams {
            resource_key: req.resource_key,
            task_id,
            attempt_epoch,
            ttl_seconds: req.ttl_seconds,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(lease_to_dto(lease)))
}

/// `POST /v1/leases/renew` — Renew an active TTL resource lease held by `(task_id, attempt_epoch)`.
pub async fn renew_lease(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RenewLeaseRequest>,
) -> Result<Json<LeaseResponse>, ApiError> {
    let rid = req_id(&headers);
    let (task_id, attempt_epoch, _) = extract_required_task_caller(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let lease = state
        .store
        .renew_lease(RenewLeaseParams {
            resource_key: req.resource_key,
            task_id,
            attempt_epoch,
            ttl_seconds: req.ttl_seconds,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(lease_to_dto(lease)))
}

/// `POST /v1/leases/release` — Explicitly release an active lease held by `(task_id, attempt_epoch)`.
pub async fn release_lease(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<ReleaseLeaseRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let (task_id, attempt_epoch, _) = extract_required_task_caller(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    state
        .store
        .release_lease(ReleaseLeaseParams {
            resource_key: req.resource_key,
            task_id,
            attempt_epoch,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/leases` — List active leases.
pub async fn list_leases(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<Vec<LeaseResponse>>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = OffsetDateTime::now_utc();
    let _ = state.store.reap_expired_and_dead_leases(now).await;
    let leases = state
        .store
        .list_leases()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(leases.into_iter().map(lease_to_dto).collect()))
}

#[derive(serde::Deserialize, Default)]
pub struct DlqQuery {
    pub workflow_id: Option<Uuid>,
    pub mailbox_id: Option<String>,
}

pub(super) fn mailbox_msg_to_dto(m: StoredMailboxMessage) -> MailboxMessageResponse {
    MailboxMessageResponse {
        message_id: m.message_id,
        workflow_id: m.workflow_id,
        sender_task_id: m.sender_task_id,
        recipient_mailbox: m.recipient_mailbox,
        topic: m.topic,
        message_type: m.message_type,
        schema_version: m.schema_version,
        payload: m.payload,
        taint_state: m.taint_state,
        offloaded: m.offloaded,
        delivery_attempts: m.delivery_attempts,
        max_deliveries: m.max_deliveries,
        status: m.status,
        dlq_reason: m.dlq_reason,
        created_at: m.created_at,
        expires_at: m.expires_at,
        acked_at: m.acked_at,
    }
}

/// `POST /v1/messages/send` — Send a typed direct mailbox message.
pub async fn send_mailbox_message(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SendMailboxMessageRequest>,
) -> Result<(StatusCode, Json<MailboxMessageResponse>), ApiError> {
    let rid = req_id(&headers);
    let sender_task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        sender_task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let sender_epoch = extract_epoch_header(&headers, rid)?;
    let msg = state
        .store
        .send_mailbox_message(SendMailboxMessageParams {
            sender_task_id,
            sender_epoch,
            recipient_mailbox: req.recipient_mailbox,
            message_type: req.message_type,
            schema_version: req.schema_version,
            payload: req.payload,
            payload_schema: req.payload_schema,
            idempotency_key: req.idempotency_key,
            max_deliveries: req.max_deliveries.unwrap_or(3),
            ttl_seconds: req.ttl_seconds,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(mailbox_msg_to_dto(msg))))
}

/// `POST /v1/topics/subscribe` — Subscribe a mailbox to a workflow pub-sub topic.
pub async fn subscribe_topic(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SubscribeTopicRequest>,
) -> Result<Json<TopicSubscriptionDto>, ApiError> {
    let rid = req_id(&headers);
    let action = caller_action(&principal, AuthAction::SubmitTask);
    if let Some(wf_id) = req.workflow_id {
        require_workflow_access(&state, &principal, wf_id, action, rid).await?;
    } else {
        authorize_action(&principal, &principal.tenant_id, action)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    let (task_id, attempt_epoch) = if headers.contains_key("x-orbit-task-id") {
        (
            Some(extract_task_header(&headers, rid)?),
            Some(extract_epoch_header(&headers, rid)?),
        )
    } else {
        (None, None)
    };
    let sub = state
        .store
        .subscribe_topic(SubscribeTopicParams {
            workflow_id: req.workflow_id,
            task_id,
            attempt_epoch,
            topic: req.topic,
            mailbox_id: req.mailbox_id,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(TopicSubscriptionDto {
        workflow_id: sub.workflow_id,
        topic: sub.topic,
        mailbox_id: sub.mailbox_id,
        created_at: sub.created_at,
    }))
}

/// `POST /v1/topics/unsubscribe` — Unsubscribe a mailbox from a pub-sub topic.
pub async fn unsubscribe_topic(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<UnsubscribeTopicRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let wf_id = if let Some(w) = req.workflow_id {
        require_workflow_access(
            &state,
            &principal,
            w,
            caller_action(&principal, AuthAction::SubmitTask),
            rid,
        )
        .await?;
        w
    } else {
        let tid = extract_task_header(&headers, rid)?;
        require_task_access(
            &state,
            &principal,
            tid,
            caller_action(&principal, AuthAction::SubmitTask),
            rid,
        )
        .await?;
        let task = state
            .store
            .get_task(tid)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(StateError::NotFound("task not found".into()), rid)
            })?;
        task.record.workflow_id
    };
    state
        .store
        .unsubscribe_topic(wf_id, req.topic, req.mailbox_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/topics/publish` — Publish a typed message to all topic subscribers in workflow.
pub async fn publish_topic_message(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<PublishTopicRequest>,
) -> Result<Json<PublishTopicResponse>, ApiError> {
    let rid = req_id(&headers);
    let sender_task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        sender_task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let sender_epoch = extract_epoch_header(&headers, rid)?;
    let topic_c = req.topic.clone();
    let payload_c = req.payload.clone();
    let auto_steer = req.auto_steer_siblings;
    let now = OffsetDateTime::now_utc();
    let ids = state
        .store
        .publish_topic_message(PublishTopicMessageParams {
            sender_task_id,
            sender_epoch,
            topic: req.topic,
            message_type: req.message_type,
            schema_version: req.schema_version,
            payload: req.payload,
            payload_schema: req.payload_schema,
            max_deliveries: req.max_deliveries.unwrap_or(3),
            ttl_seconds: req.ttl_seconds,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let mut auto_steered_tasks = 0usize;
    if auto_steer {
        if let Ok(Some(sender_task)) = state.store.get_task(sender_task_id).await {
            let subscribers = state
                .store
                .list_running_tasks_subscribed_to_topic(
                    &principal.tenant_id,
                    sender_task.record.workflow_id,
                    &topic_c,
                    Some(sender_task_id),
                )
                .await
                .unwrap_or_default();

            let msg_text = orbit_core::format_swarm_discovery_directive(
                &topic_c,
                sender_task_id,
                &payload_c,
                orbit_core::DEFAULT_SWARM_DISCOVERY_MAX_CHARS,
            );
            for sibling in subscribers {
                let existing = state
                    .store
                    .list_steering_directives(sibling.record.id)
                    .await
                    .unwrap_or_default();
                let swarm_count = existing
                    .iter()
                    .filter(|d| d.source == "swarm_auto_steer")
                    .count();
                if swarm_count >= orbit_core::MAX_SWARM_AUTO_STEERS_PER_TASK {
                    continue;
                }
                // Monotonic taint anti-laundering: join publisher taint onto sibling before steering
                if sender_task.taint_state != orbit_core::TaintState::Clean {
                    let joined = orbit_core::merge_taint_states(
                        &sibling.taint_state,
                        &sender_task.taint_state,
                    );
                    if joined != sibling.taint_state {
                        let _ = state
                            .store
                            .update_task_taint(sibling.record.id, &joined, now)
                            .await;
                    }
                }
                if state
                    .store
                    .enqueue_steering_directive(orbit_state::CreateSteeringDirectiveParams {
                        tenant_id: principal.tenant_id.clone(),
                        task_id: sibling.record.id,
                        source: "swarm_auto_steer".to_string(),
                        actor: format!("task:{sender_task_id}"),
                        message: msg_text.clone(),
                        persistent: false,
                        now,
                    })
                    .await
                    .is_ok()
                {
                    auto_steered_tasks += 1;
                }
            }
            if auto_steered_tasks > 0 {
                let _ = state
                    .store
                    .record_event(RecordEventParams {
                        ts: now,
                        workflow_id: sender_task.record.workflow_id,
                        task_id: Some(sender_task_id),
                        attempt_epoch: Some(sender_epoch),
                        execution_mode: sender_task.execution_mode,
                        kind: orbit_core::EventKind::SwarmDiscoveryBroadcast,
                        detail: serde_json::json!({
                            "topic": topic_c,
                            "sender_task_id": sender_task_id,
                            "auto_steered_count": auto_steered_tasks,
                        }),
                    })
                    .await;
            }
        }
    }

    Ok(Json(PublishTopicResponse {
        topic: topic_c,
        published_count: ids.len(),
        message_ids: ids,
        auto_steered_tasks,
    }))
}

/// `POST /v1/mailboxes/{mailbox_id}/receive` — Claim & deliver pending messages (with taint propagation).
pub async fn receive_mailbox_messages(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(mailbox_id): Path<String>,
    body: Option<Json<ReceiveMailboxRequest>>,
) -> Result<Json<ReceiveMailboxResponse>, ApiError> {
    let rid = req_id(&headers);
    let reader_task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        reader_task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let reader_epoch = extract_epoch_header(&headers, rid)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let msgs = state
        .store
        .receive_mailbox_messages(ReceiveMailboxParams {
            reader_task_id,
            reader_epoch,
            workflow_id: req.workflow_id,
            mailbox_id: mailbox_id.clone(),
            limit: req.limit.max(1),
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ReceiveMailboxResponse {
        mailbox_id,
        messages: msgs.into_iter().map(mailbox_msg_to_dto).collect(),
    }))
}

/// `POST /v1/messages/{message_id}/ack` — Acknowledge delivered message processing.
pub async fn ack_mailbox_message(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(message_id): Path<Uuid>,
) -> Result<Json<MailboxMessageResponse>, ApiError> {
    let rid = req_id(&headers);
    let task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let epoch = extract_epoch_header(&headers, rid)?;
    let msg = state
        .store
        .ack_mailbox_message(
            MessageId::from_uuid(message_id),
            task_id,
            epoch,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(mailbox_msg_to_dto(msg)))
}

/// `POST /v1/messages/{message_id}/nack` — Reject message delivery (routes to DLQ on max_deliveries).
pub async fn nack_mailbox_message(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(message_id): Path<Uuid>,
    body: Option<Json<NackMessageRequest>>,
) -> Result<Json<MailboxMessageResponse>, ApiError> {
    let rid = req_id(&headers);
    let task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let epoch = extract_epoch_header(&headers, rid)?;
    let reason = body
        .and_then(|Json(b)| b.reason)
        .unwrap_or_else(|| "nacked".to_string());
    let msg = state
        .store
        .nack_mailbox_message(
            MessageId::from_uuid(message_id),
            task_id,
            epoch,
            reason,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(mailbox_msg_to_dto(msg)))
}

/// `GET /v1/dlq` — List dead-lettered and expired mailbox messages.
pub async fn list_dlq_messages(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<DlqQuery>,
) -> Result<Json<Vec<MailboxMessageResponse>>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(wf) = q.workflow_id {
        require_workflow_access(
            &state,
            &principal,
            WorkflowId::from_uuid(wf),
            AuthAction::ReadState,
            rid,
        )
        .await?;
    }
    let now = OffsetDateTime::now_utc();
    let _ = state.store.reap_expired_messages(now).await;
    let msgs = state
        .store
        .list_dlq_messages(q.workflow_id.map(WorkflowId::from_uuid), q.mailbox_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(msgs.into_iter().map(mailbox_msg_to_dto).collect()))
}

/// `POST /v1/workflows/{workflow_id}/supervision` — Configure workflow failure supervision policy.
pub async fn set_workflow_supervision_policy(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
    Json(req): Json<SetSupervisionPolicyRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let wf_id = WorkflowId::from_uuid(workflow_id);
    require_workflow_access(&state, &principal, wf_id, AuthAction::SubmitTask, rid).await?;
    state
        .store
        .set_workflow_supervision_policy(wf_id, req.policy, OffsetDateTime::now_utc())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn require_planner(
    state: &AppState,
    rid: Option<Uuid>,
) -> Result<&Arc<PlanningEngine<dyn StateStore>>, ApiError> {
    state.planner.as_ref().ok_or_else(|| ApiError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        body: ApiErrorResponse::new(
            "PLANNER_UNAVAILABLE",
            "planning engine is not configured on this daemon",
            false,
            rid,
        ),
    })
}

/// `POST /v1/plans` — Propose, validate, and optionally submit an execution plan (`CAP-012` Step 4.2).
pub async fn create_plan(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreatePlanRequest>,
) -> Result<(StatusCode, Json<ExecutionPlanResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManagePlan)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(reason) = state.ops.drain_mode_reason() {
        return Err(ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiErrorResponse::new("PLATFORM_DRAIN_MODE", reason, true, rid),
        });
    }
    let planner = require_planner(&state, rid)?;
    let now = OffsetDateTime::now_utc();
    let resp = planner
        .create_plan_for_tenant(req, &principal.tenant_id, now)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        state
            .store
            .set_plan_tenant(resp.plan.plan_id, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }
    Ok((StatusCode::CREATED, Json(resp)))
}

/// `GET /v1/plans` — List execution plans ordered by most recent.
pub async fn list_plans(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListPlansResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let planner = require_planner(&state, rid)?;
    let all_plans = planner
        .list_plans()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut plans = Vec::with_capacity(all_plans.len());
    for p in all_plans {
        let owner = state
            .store
            .get_plan_tenant(p.plan_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        if owner.as_ref() == Some(&principal.tenant_id) {
            plans.push(p);
        }
    }
    Ok(Json(ListPlansResponse { plans }))
}

/// `GET /v1/plans/{plan_id}` — Fetch an execution plan and its immutable revision history.
pub async fn get_plan(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(plan_id): Path<String>,
) -> Result<Json<ExecutionPlanResponse>, ApiError> {
    let rid = req_id(&headers);
    let planner = require_planner(&state, rid)?;
    let parsed_id = plan_id
        .parse::<Uuid>()
        .map(PlanId::from_uuid)
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "invalid plan_id: expected UUID".to_string(),
                }),
                rid,
            )
        })?;
    require_plan_access(&state, &principal, parsed_id, AuthAction::ReadState, rid).await?;
    let resp = planner
        .get_plan(parsed_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::PlanNotFound { plan_id: parsed_id }),
                rid,
            )
        })?;
    Ok(Json(resp))
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct ApprovePlanBody {
    pub approved: Option<bool>,
    pub reason: Option<String>,
}

/// `POST /v1/plans/{plan_id}/approve` — Approve or reject a `paused_for_approval` plan.
///
/// Missing body or `approved: true` approves and submits the DAG; `approved: false`
/// transitions the plan to `rejected` without submitting any tasks.
pub async fn approve_plan(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(plan_id): Path<String>,
    body: Option<Json<ApprovePlanBody>>,
) -> Result<Json<ExecutionPlanResponse>, ApiError> {
    let rid = req_id(&headers);
    let planner = require_planner(&state, rid)?;
    let parsed_id = plan_id
        .parse::<Uuid>()
        .map(PlanId::from_uuid)
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "invalid plan_id: expected UUID".to_string(),
                }),
                rid,
            )
        })?;
    require_plan_access(&state, &principal, parsed_id, AuthAction::ManagePlan, rid).await?;
    let now = OffsetDateTime::now_utc();
    let payload = body.map(|Json(b)| b).unwrap_or_default();
    let resp = if payload.approved == Some(false) {
        planner
            .reject_plan(parsed_id, payload.reason, now)
            .await
            .map_err(|e| ApiError::from_gateway(e, rid))?
    } else {
        let r = planner
            .approve_plan(parsed_id, now)
            .await
            .map_err(|e| ApiError::from_gateway(e, rid))?;
        state.supervisor.notify_work();
        r
    };
    Ok(Json(resp))
}

/// `POST /v1/plans/{plan_id}/replan` — Trigger bounded replanning after a recoverable failure.
pub async fn replan_workflow(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(plan_id): Path<String>,
    Json(req): Json<TriggerReplanRequest>,
) -> Result<Json<ExecutionPlanResponse>, ApiError> {
    let rid = req_id(&headers);
    let planner = require_planner(&state, rid)?;
    let parsed_id = plan_id
        .parse::<Uuid>()
        .map(PlanId::from_uuid)
        .map_err(|_| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "invalid plan_id: expected UUID".to_string(),
                }),
                rid,
            )
        })?;
    require_plan_access(&state, &principal, parsed_id, AuthAction::ManagePlan, rid).await?;
    let now = OffsetDateTime::now_utc();
    let resp = planner
        .replan_workflow_for_tenant(parsed_id, req, &principal.tenant_id, now)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

pub(super) fn require_context_builder(
    state: &AppState,
    rid: Option<Uuid>,
) -> Result<&Arc<ContextBuilderService<dyn StateStore>>, ApiError> {
    state.context_builder.as_ref().ok_or_else(|| ApiError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        body: ApiErrorResponse::new(
            "CONTEXT_BUILDER_UNAVAILABLE",
            "context builder is not configured on this daemon",
            false,
            rid,
        ),
    })
}

pub(super) fn require_verifier(
    state: &AppState,
    rid: Option<Uuid>,
) -> Result<&Arc<VerificationEngine<dyn StateStore>>, ApiError> {
    state.verifier.as_ref().ok_or_else(|| ApiError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        body: ApiErrorResponse::new(
            "VERIFIER_UNAVAILABLE",
            "verification engine is not configured on this daemon",
            false,
            rid,
        ),
    })
}

/// `POST /v1/context/build` — Assemble a bounded, taint-tracked cross-model context bundle.
pub async fn build_context(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<BuildContextRequest>,
) -> Result<(StatusCode, Json<ContextBundleResponse>), ApiError> {
    let rid = req_id(&headers);
    require_workflow_access(
        &state,
        &principal,
        req.workflow_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let cb = require_context_builder(&state, rid)?;
    let now = OffsetDateTime::now_utc();
    let bundle = cb
        .build_context(req, now)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok((StatusCode::CREATED, Json(ContextBundleResponse { bundle })))
}

/// `GET /v1/workflows/{workflow_id}/context-bundles` — List context bundles for a workflow.
pub async fn list_context_bundles(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
) -> Result<Json<ListContextBundlesResponse>, ApiError> {
    let rid = req_id(&headers);
    let wf_id = WorkflowId::from_uuid(workflow_id);
    require_workflow_access(&state, &principal, wf_id, AuthAction::ReadState, rid).await?;
    let cb = require_context_builder(&state, rid)?;
    let bundles = cb
        .list_bundles(wf_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListContextBundlesResponse { bundles }))
}

/// `POST /v1/verifications/run` — Execute deterministic and/or LLM-judge verification checks.
pub async fn run_verification(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RunVerificationRequest>,
) -> Result<(StatusCode, Json<VerificationResponse>), ApiError> {
    let rid = req_id(&headers);
    require_workflow_access(
        &state,
        &principal,
        req.workflow_id,
        AuthAction::SubmitTask,
        rid,
    )
    .await?;
    let verifier = require_verifier(&state, rid)?;
    let now = OffsetDateTime::now_utc();
    let resp = verifier
        .run_verification(req, now)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok((StatusCode::CREATED, Json(resp)))
}

/// `GET /v1/verifications/{verification_id}` — Fetch a verification result by ID.
pub async fn get_verification(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(verification_id): Path<Uuid>,
) -> Result<Json<VerificationResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let verifier = require_verifier(&state, rid)?;
    let vid = VerificationId::from_uuid(verification_id);
    let verification = verifier
        .get_verification(vid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::VerificationNotFound {
                    verification_id: vid,
                }),
                rid,
            )
        })?;
    require_workflow_access(
        &state,
        &principal,
        verification.workflow_id,
        AuthAction::ReadState,
        rid,
    )
    .await?;
    let cascade_summary = verification.cascade_summary.clone();
    Ok(Json(VerificationResponse {
        verification,
        replan_triggered_plan: None,
        feedback_directive: None,
        surgical_repair: None,
        cascade_summary,
    }))
}

/// `GET /v1/workflows/{workflow_id}/verifications` — List verifications for a workflow.
pub async fn list_verifications(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
) -> Result<Json<ListVerificationsResponse>, ApiError> {
    let rid = req_id(&headers);
    let wf_id = WorkflowId::from_uuid(workflow_id);
    require_workflow_access(&state, &principal, wf_id, AuthAction::ReadState, rid).await?;
    let verifier = require_verifier(&state, rid)?;
    let verifications = verifier
        .list_verifications(wf_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListVerificationsResponse { verifications }))
}
