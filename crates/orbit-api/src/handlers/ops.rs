//! HTTP control plane ops handlers.

use super::*;

/// `GET /v1/health`
/// `GET /metrics` — Prometheus / OpenMetrics text exposition (`0.0.4`).
pub async fn prometheus_metrics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(ref expected) = state.ops.metrics_bearer_token {
        let presented = crate::auth::extract_token(&headers).unwrap_or("");
        if !orbit_core::constant_time_eq_bytes(expected.as_bytes(), presented.as_bytes()) {
            return (
                StatusCode::UNAUTHORIZED,
                Json(ApiErrorResponse::new(
                    "UNAUTHENTICATED",
                    "valid metrics bearer token required",
                    false,
                    req_id(&headers),
                )),
            )
                .into_response();
        }
    }

    let now = OffsetDateTime::now_utc();
    let snapshot = match state.store.compute_metrics_snapshot().await {
        Ok(s) => s,
        Err(e) => return ApiError::from_state(e, req_id(&headers)).into_response(),
    };

    let mut counts = crate::metrics_prom::TaskStateCounts::default();
    if let Ok(grouped) = state.store.count_tasks_by_status().await {
        for (st, n) in grouped {
            match st {
                orbit_core::TaskState::Created => counts.created += n,
                orbit_core::TaskState::Queued => counts.queued += n,
                orbit_core::TaskState::Running => counts.running += n,
                orbit_core::TaskState::WaitingSync => counts.waiting_sync += n,
                orbit_core::TaskState::Paused => counts.paused += n,
                orbit_core::TaskState::Conflicted => counts.conflicted += n,
                orbit_core::TaskState::Quarantined => counts.quarantined += n,
                orbit_core::TaskState::Recovering => counts.recovering += n,
                orbit_core::TaskState::Completed => counts.completed += n,
                orbit_core::TaskState::Failed => counts.failed += n,
                orbit_core::TaskState::Cancelled => counts.cancelled += n,
            }
        }
    }

    let providers = if let Some(ref gw) = state.gateway {
        gw.health_registry().snapshot_all(now)
    } else {
        std::collections::BTreeMap::new()
    };

    let ops = crate::metrics_prom::OpsCounters {
        draining: state.draining.load(std::sync::atomic::Ordering::SeqCst),
        gc_runs_total: state
            .ops
            .gc_runs_total
            .load(std::sync::atomic::Ordering::Relaxed),
        gc_rows_reclaimed_total: state
            .ops
            .gc_rows_reclaimed_total
            .load(std::sync::atomic::Ordering::Relaxed),
        gc_artifacts_reclaimed_total: state
            .ops
            .gc_artifacts_reclaimed_total
            .load(std::sync::atomic::Ordering::Relaxed),
        rate_limited_requests_total: state
            .ops
            .rate_limiter
            .rate_limited_total
            .load(std::sync::atomic::Ordering::Relaxed),
        http_latency: state
            .ops
            .http_latency
            .lock()
            .map(|g| g.snapshot())
            .unwrap_or_default(),
    };

    let body = crate::metrics_prom::render_prometheus_metrics(&snapshot, &counts, &providers, &ops);
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// `GET /v1/metrics`
pub async fn get_metrics(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<MetricsSnapshotResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let snap = state
        .store
        .compute_metrics_snapshot()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(MetricsSnapshotResponse {
        tasks_total: snap.tasks_total,
        tasks_completed: snap.tasks_completed,
        tasks_failed: snap.tasks_failed,
        tasks_paused: snap.tasks_paused,
        task_success_rate: snap.task_success_rate,
        recoveries_total: snap.recoveries_total,
        recovery_success_rate: snap.recovery_success_rate,
        mean_recovery_time_ms: snap.mean_recovery_time_ms,
        mean_queue_wait_ms: snap.mean_queue_wait_ms,
        measured_input_tokens: snap.measured_input_tokens,
        measured_output_tokens: snap.measured_output_tokens,
        measured_cost_nano_usd: snap.measured_cost_nano_usd,
        estimated_input_tokens: snap.estimated_input_tokens,
        estimated_output_tokens: snap.estimated_output_tokens,
        estimated_cost_nano_usd: snap.estimated_cost_nano_usd,
        tokens_per_successful_task: snap.tokens_per_successful_task,
        cost_per_successful_task_nano_usd: snap.cost_per_successful_task_nano_usd,
        llm_calls_total: snap.llm_calls_total,
        llm_calls_replayed: snap.llm_calls_replayed,
        tool_calls_total: snap.tool_calls_total,
        tool_calls_replayed: snap.tool_calls_replayed,
        llm_calls_per_task: snap.llm_calls_per_task,
        tool_calls_per_task: snap.tool_calls_per_task,
        replay_avoided_cost_nano_usd: snap.replay_avoided_cost_nano_usd,
        gateway_overhead_median_ms: snap.gateway_overhead_median_ms,
        gateway_overhead_p95_ms: snap.gateway_overhead_p95_ms,
        by_model: snap
            .by_model
            .into_iter()
            .map(|m| ModelMetricsDto {
                model: m.model,
                calls_total: m.calls_total,
                calls_replayed: m.calls_replayed,
                measured_input_tokens: m.measured_input_tokens,
                measured_output_tokens: m.measured_output_tokens,
                measured_cost_nano_usd: m.measured_cost_nano_usd,
                estimated_input_tokens: m.estimated_input_tokens,
                estimated_output_tokens: m.estimated_output_tokens,
                estimated_cost_nano_usd: m.estimated_cost_nano_usd,
            })
            .collect(),
        by_tool: snap
            .by_tool
            .into_iter()
            .map(|t| ToolMetricsDto {
                tool_name: t.tool_name,
                calls_total: t.calls_total,
                calls_replayed: t.calls_replayed,
                mean_latency_ms: t.mean_latency_ms,
            })
            .collect(),
        queue_depth: snap.queue_depth,
        backpressure_rejections_total: state.supervisor.backpressure_rejections_total(),
        active_workflows_running: snap.active_workflows_running,
        per_priority_queued: snap.per_priority_queued,
        llm_cache_hits_total: snap.llm_cache_hits_total,
        cache_avoided_cost_nano_usd: snap.cache_avoided_cost_nano_usd,
        model_fallbacks_total: snap.model_fallbacks_total,
        budget_tier_restrictions_total: snap.budget_tier_restrictions_total,
        preemptions_total: state.supervisor.preemptions_total(),
        remote_dispatches_total: state.supervisor.remote_dispatches_total(),
        unschedulable_placement_tasks: state.supervisor.unschedulable_placement_tasks(),
    }))
}

// ── Phase 6 Step 6.1: Multi-Tenancy, API Keys & Audit Export Handlers ────────

pub(super) fn stored_api_key_to_dto(k: StoredApiKey) -> ApiKeyDto {
    let masked_key = orbit_core::mask_orbit_api_key(&k.key_prefix, k.key_suffix.as_deref());
    let retrievable = k.encrypted_secret_blob.is_some();
    ApiKeyDto {
        key_id: k.key_id,
        tenant_id: k.tenant_id,
        name: k.name,
        project_id: k.project_id,
        key_prefix: k.key_prefix,
        masked_key,
        retrievable,
        roles: k.roles,
        expires_at: k.expires_at,
        revoked_at: k.revoked_at,
        last_used_at: k.last_used_at,
        total_requests: k.total_requests,
        created_at: k.created_at,
    }
}

/// `POST /v1/tenants`
pub async fn create_tenant(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateTenantRequest>,
) -> Result<(StatusCode, Json<TenantResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTenant)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let lic_status = enforce_runtime_license(&state, rid).await?;
    if let Some(max_tenants) = lic_status.max_tenants {
        let existing = state
            .store
            .list_tenants()
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        if existing.len() >= max_tenants {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::LicenseTierRequired {
                    required: format!("max_tenants > {max_tenants}"),
                    current: lic_status.tier.as_str().to_string(),
                    feature: "multi_tenancy".to_string(),
                }),
                rid,
            ));
        }
    }
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::TenantAccessDenied {
                principal_tenant: principal.tenant_id.to_string(),
                target_tenant: DEFAULT_TENANT_ID.to_string(),
            }),
            rid,
        ));
    }
    let now = OffsetDateTime::now_utc();
    let record = TenantRecord {
        tenant_id: req.tenant_id,
        display_name: req.display_name,
        status: TenantStatus::Active,
        quota: req.quota,
        created_at: now,
    };
    let created = state
        .store
        .create_tenant(&record)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    record_system_tenant_event(
        &state,
        &created.tenant_id,
        EventKind::TenantCreated,
        serde_json::json!({
            "tenant_id": created.tenant_id.as_str(),
            "created_by": principal.subject,
        }),
        now,
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(TenantResponse { tenant: created }),
    ))
}

/// `GET /v1/tenants`
pub async fn list_tenants(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListTenantsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let tenants = if principal.tenant_id.as_str() == DEFAULT_TENANT_ID
        && principal.roles.contains(&Role::Admin)
    {
        state
            .store
            .list_tenants()
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
    } else {
        state
            .store
            .get_tenant(&principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .into_iter()
            .collect()
    };
    Ok(Json(ListTenantsResponse { tenants }))
}

/// `PATCH /v1/tenants/{tenant_id}`
pub async fn update_tenant(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(req): Json<UpdateTenantRequest>,
) -> Result<Json<TenantResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid =
        TenantId::new(&tenant_id).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if principal.tenant_id.as_str() == DEFAULT_TENANT_ID && principal.roles.contains(&Role::Admin) {
        // Global default admin can manage any tenant.
    } else {
        authorize_action(&principal, &tid, AuthAction::ManageTenant)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    let updated = state
        .store
        .update_tenant_status(&tid, req.status)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let now = OffsetDateTime::now_utc();
    record_system_tenant_event(
        &state,
        &tid,
        EventKind::TenantUpdated,
        serde_json::json!({
            "tenant_id": tid.as_str(),
            "status": updated.status,
            "updated_by": principal.subject,
        }),
        now,
    )
    .await;
    Ok(Json(TenantResponse { tenant: updated }))
}

/// `POST /v1/auth/keys`
pub async fn create_api_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<CreateApiKeyRequest>,
) -> Result<(StatusCode, Json<CreateApiKeyResponse>), ApiError> {
    let rid = req_id(&headers);
    if principal.tenant_id.as_str() == DEFAULT_TENANT_ID && principal.roles.contains(&Role::Admin) {
        // Global default admin can issue keys for any tenant.
    } else {
        authorize_action(&principal, &req.tenant_id, AuthAction::ManageTenant)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    state
        .store
        .get_tenant(&req.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::TenantNotFound {
                    tenant_id: req.tenant_id.to_string(),
                }),
                rid,
            )
        })?;

    let clean_name = orbit_core::validate_key_display_name(&req.name)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let resolved_project_id = if let Some(ref pref) = req.project_id {
        let proj = state
            .store
            .get_tenant_project(&req.tenant_id, pref)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(
                    StateError::Core(CoreError::ProjectNotFound {
                        project_ref: pref.clone(),
                    }),
                    rid,
                )
            })?;
        Some(proj.project_id)
    } else {
        None
    };

    let now = OffsetDateTime::now_utc();
    let expires_at = req
        .expires_in_seconds
        .map(|s| now + time::Duration::seconds(s as i64));
    let (plaintext_key, key_prefix, key_suffix, key_hash_sha256) =
        crate::auth::generate_scoped_orbit_api_key(resolved_project_id.is_some());
    let key_id = Uuid::new_v4();
    let encrypted_secret_blob = state.ops.vault_master_key().and_then(|master_key| {
        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&Uuid::new_v4().as_bytes()[..12]);
        orbit_core::encrypt_tenant_secret_v2(
            &master_key,
            &nonce,
            &req.tenant_id,
            &key_id.to_string(),
            "orbit_api_key",
            &plaintext_key,
        )
        .ok()
        .map(|ct| {
            let mut blob = Vec::with_capacity(12 + ct.len());
            blob.extend_from_slice(&nonce);
            blob.extend_from_slice(&ct);
            blob
        })
    });
    let stored = state
        .store
        .create_api_key(CreateApiKeyParams {
            key_id,
            tenant_id: req.tenant_id.clone(),
            name: clean_name,
            project_id: resolved_project_id,
            key_prefix,
            key_suffix: Some(key_suffix),
            key_hash_sha256,
            encrypted_secret_blob,
            roles: req.roles,
            expires_at,
            created_at: now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    record_system_tenant_event(
        &state,
        &req.tenant_id,
        EventKind::ApiKeyIssued,
        serde_json::json!({
            "key_id": stored.key_id,
            "key_prefix": stored.key_prefix,
            "issued_by": principal.subject,
        }),
        now,
    )
    .await;

    Ok((
        StatusCode::CREATED,
        Json(CreateApiKeyResponse {
            key: stored_api_key_to_dto(stored),
            plaintext_key,
        }),
    ))
}

/// Query parameters for `GET /v1/auth/keys`.
#[derive(Debug, serde::Deserialize)]
pub struct ListApiKeysQuery {
    pub tenant_id: Option<String>,
}

/// `GET /v1/auth/keys`
pub async fn list_api_keys(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ListApiKeysQuery>,
) -> Result<Json<ListApiKeysResponse>, ApiError> {
    let rid = req_id(&headers);
    let target_tenant = if let Some(raw) = query.tenant_id {
        TenantId::new(raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?
    } else {
        principal.tenant_id.clone()
    };
    if principal.tenant_id.as_str() == DEFAULT_TENANT_ID && principal.roles.contains(&Role::Admin) {
        // Default admin can inspect keys for any tenant.
    } else {
        authorize_action(&principal, &target_tenant, AuthAction::ManageTenant)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    let keys = state
        .store
        .list_api_keys(&target_tenant)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListApiKeysResponse {
        keys: keys.into_iter().map(stored_api_key_to_dto).collect(),
    }))
}

/// `DELETE /v1/auth/keys/{key_id}`
pub async fn revoke_api_key(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(key_id): Path<Uuid>,
    Query(query): Query<ListApiKeysQuery>,
) -> Result<Json<ApiKeyDto>, ApiError> {
    let rid = req_id(&headers);
    let target_tenant = if let Some(raw) = query.tenant_id {
        TenantId::new(raw).map_err(|e| ApiError::from_state(StateError::Core(e), rid))?
    } else {
        principal.tenant_id.clone()
    };
    if principal.tenant_id.as_str() == DEFAULT_TENANT_ID && principal.roles.contains(&Role::Admin) {
        // Default admin can revoke keys for any tenant.
    } else {
        authorize_action(&principal, &target_tenant, AuthAction::ManageTenant)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    let now = OffsetDateTime::now_utc();
    let revoked = state
        .store
        .revoke_api_key(&target_tenant, key_id, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    record_system_tenant_event(
        &state,
        &target_tenant,
        EventKind::ApiKeyRevoked,
        serde_json::json!({
            "key_id": revoked.key_id,
            "revoked_by": principal.subject,
        }),
        now,
    )
    .await;
    Ok(Json(stored_api_key_to_dto(revoked)))
}

/// Query parameters for `GET /v1/audit/export`.
#[derive(Debug, serde::Deserialize)]
pub struct AuditExportQuery {
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    pub limit: Option<u32>,
}

/// `GET /v1/audit/export`
pub async fn export_audit(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<AuditExportQuery>,
) -> Result<Json<AuditExportResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ExportAudit)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let limit = query.limit.unwrap_or(1000).clamp(1, 10_000);
    let events = state
        .store
        .export_audit_events(&principal.tenant_id, query.since, limit)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let exported_at = OffsetDateTime::now_utc();
    let event_count = events.len();
    let event_dtos: Vec<EventItemDto> = events.into_iter().map(event_to_dto).collect();
    let mut jsonl = Vec::new();
    for ev in &event_dtos {
        if let Ok(line) = serde_json::to_string(ev) {
            jsonl.extend_from_slice(line.as_bytes());
            jsonl.push(b'\n');
        }
    }
    let bundle_digest = compute_audit_bundle_digest(&jsonl);
    record_system_tenant_event(
        &state,
        &principal.tenant_id,
        EventKind::AuditExported,
        serde_json::json!({
            "event_count": event_count,
            "bundle_digest": bundle_digest.as_str(),
            "exported_by": principal.subject,
        }),
        exported_at,
    )
    .await;
    Ok(Json(AuditExportResponse {
        tenant_id: principal.tenant_id,
        exported_at,
        event_count,
        bundle_digest,
        events: event_dtos,
    }))
}

/// `GET /v1/dashboard/summary`
pub async fn dashboard_summary(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<DashboardSummaryResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let (_, health_resp) = health(State(state.clone()), headers.clone()).await;
    let Json(metrics_resp) = get_metrics(
        State(state.clone()),
        Extension(principal.clone()),
        headers.clone(),
    )
    .await?;
    let tasks = state
        .store
        .list_tasks_for_tenant(&principal.tenant_id, None, 1000)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let mut active_tasks_count = 0u64;
    let mut queued_tasks_count = 0u64;
    let mut paused_tasks_count = 0u64;
    let mut completed_tasks_count = 0u64;
    let mut failed_tasks_count = 0u64;
    for t in &tasks {
        match t.record.state {
            TaskState::Running | TaskState::Recovering | TaskState::WaitingSync => {
                active_tasks_count += 1;
            }
            TaskState::Created | TaskState::Queued => queued_tasks_count += 1,
            TaskState::Paused | TaskState::Conflicted | TaskState::Quarantined => {
                paused_tasks_count += 1;
            }
            TaskState::Completed => completed_tasks_count += 1,
            TaskState::Failed | TaskState::Cancelled => failed_tasks_count += 1,
        }
    }

    let pending_effects = state
        .store
        .list_pending_outcome_unknown_effects_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let quarantined_tools = state
        .store
        .list_tools_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .filter(|t| t.quarantined)
        .count() as u64;
    let pending_plans_count = if let Some(planner) = &state.planner {
        planner
            .list_plans_for_tenant(&principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .into_iter()
            .filter(|p| p.status == orbit_core::PlanStatus::PausedForApproval)
            .count() as u64
    } else {
        0
    };

    let workers = state
        .store
        .list_workers()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let mut workers_online = 0u64;
    let mut workers_draining = 0u64;
    let mut workers_remote = 0u64;
    for w in &workers {
        if w.draining {
            workers_draining += 1;
        } else if w.status != "offline" {
            workers_online += 1;
        }
        if w.is_remote {
            workers_remote += 1;
        }
    }

    let recent_events: Vec<EventItemDto> = state
        .store
        .list_recent_audit_events(&principal.tenant_id, 25)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(event_to_dto)
        .collect();

    Ok(Json(DashboardSummaryResponse {
        tenant_id: principal.tenant_id.to_string(),
        auth_mode: state.auth_config.mode.as_str().to_string(),
        health: health_resp.0,
        metrics: metrics_resp,
        active_tasks_count,
        queued_tasks_count,
        paused_tasks_count,
        completed_tasks_count,
        failed_tasks_count,
        pending_approvals_count: pending_effects.len() as u64
            + pending_plans_count
            + quarantined_tools,
        workers_online,
        workers_draining,
        workers_remote,
        recent_events,
    }))
}

/// `GET /v1/approvals/pending`
pub async fn pending_approvals(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<PendingApprovalsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let outcome_unknown_effects = state
        .store
        .list_pending_outcome_unknown_effects_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(effect_to_response)
        .collect();

    let pending_plans = if let Some(planner) = &state.planner {
        planner
            .list_plans_for_tenant(&principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .into_iter()
            .filter(|p| p.status == orbit_core::PlanStatus::PausedForApproval)
            .collect()
    } else {
        Vec::new()
    };

    let quarantined_tools = state
        .store
        .list_tools_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .filter(|t| t.quarantined)
        .map(tool_to_dto)
        .collect();

    Ok(Json(PendingApprovalsResponse {
        outcome_unknown_effects,
        pending_plans,
        quarantined_tools,
    }))
}

/// Query parameters for `GET /v1/events/stream`.
#[derive(Debug, serde::Deserialize)]
pub struct StreamEventsQuery {
    pub workflow_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub after_seq_id: Option<i64>,
    pub poll_ms: Option<u64>,
}

/// `GET /v1/events/stream` — Real-time tenant-scoped Server-Sent Events stream.
/// Formats an explicit `event: resync` SSE frame when an SSE stream lags behind.
pub fn sse_resync_event(skipped: u64) -> Event {
    Event::default()
        .event("resync")
        .json_data(serde_json::json!({
            "reason": "lagged",
            "skipped": skipped,
        }))
        .expect("static resync json serializes")
}

pub async fn stream_events(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<StreamEventsQuery>,
) -> Result<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let last_event_id_hdr = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok());
    let mut cursor = query.after_seq_id.or(last_event_id_hdr).unwrap_or(0);
    let base_poll_ms = query.poll_ms.unwrap_or(250).clamp(100, 5000);
    let mut current_poll_ms = base_poll_ms;
    let max_idle_poll_ms = base_poll_ms.max(2000);
    let wf_filter = query.workflow_id.map(WorkflowId::from_uuid);
    let task_filter = query.task_id.map(TaskId::from_uuid);
    let store = Arc::clone(&state.store);
    let tenant_id = principal.tenant_id.clone();

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        loop {
            if tx.is_closed() {
                break;
            }
            let mut delivered_any = false;
            match store
                .list_events_after_seq(&tenant_id, cursor, wf_filter, task_filter, 100)
                .await
            {
                Ok(events) => {
                    for ev in events {
                        let seq = ev.seq_id.as_u64() as i64;
                        let dto = event_to_dto(ev);
                        if let Ok(sse_ev) = Event::default()
                            .id(seq.to_string())
                            .event("orbit_event")
                            .json_data(&dto)
                        {
                            if tx.send(Ok(sse_ev)).await.is_err() {
                                return;
                            }
                            cursor = seq;
                            delivered_any = true;
                        }
                    }
                }
                Err(_) => {
                    if tx.is_closed() {
                        return;
                    }
                }
            }
            current_poll_ms = if delivered_any {
                base_poll_ms
            } else {
                current_poll_ms.saturating_mul(2).min(max_idle_poll_ms)
            };
            tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(std::time::Duration::from_millis(current_poll_ms)) => {}
            }
        }
    });

    Ok(Sse::new(tokio_stream::wrappers::ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

#[derive(Debug, serde::Deserialize)]
pub struct ListWorkflowsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /v1/workflows` — Tenant-scoped live workflow progress, honest ETA, and savings.
pub async fn list_workflows(
    State(state): State<AppState>,
    Extension(principal): Extension<orbit_core::AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ListWorkflowsQuery>,
) -> Result<Json<orbit_protocol::ListWorkflowsResponse>, ApiError> {
    let rid = req_id(&headers);
    orbit_core::authorize_action(
        &principal,
        &principal.tenant_id,
        orbit_core::AuthAction::ReadState,
    )
    .map_err(|e| ApiError::from_state(e.into(), rid))?;
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let rows = state
        .store
        .list_workflow_progress(&principal.tenant_id, limit)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let workflows = rows
        .into_iter()
        .map(|w| orbit_protocol::WorkflowProgressDto {
            workflow_id: w.workflow_id,
            status: w.status,
            total_tasks: w.total_tasks,
            completed_tasks: w.completed_tasks,
            running_tasks: w.running_tasks,
            paused_tasks: w.paused_tasks,
            failed_tasks: w.failed_tasks,
            progress_pct: w.progress_pct,
            started_at: w.started_at,
            elapsed_ms: w.elapsed_ms,
            eta_ms: w.eta_ms,
            active_agents: w
                .active_agents
                .into_iter()
                .map(|a| orbit_protocol::ActiveAgentRunDto {
                    task_id: a.task_id,
                    agent_id: a.agent_id,
                    worker_id: a.worker_id,
                    attempt_epoch: a.attempt_epoch,
                    provider: a.provider,
                    model: a.model,
                    current_step: a.current_step,
                    state: a.state,
                    elapsed_ms: a.elapsed_ms,
                })
                .collect(),
            spent_nano_usd: w.spent_nano_usd,
            saved_nano_usd: w.saved_nano_usd,
            input_tokens: w.input_tokens,
            output_tokens: w.output_tokens,
            replayed_calls: w.replayed_calls,
            cache_hits: w.cache_hits,
        })
        .collect();
    Ok(Json(orbit_protocol::ListWorkflowsResponse { workflows }))
}

#[derive(Debug, serde::Deserialize)]
pub struct AnalyticsRangeQuery {
    #[serde(default)]
    pub range: Option<String>,
}

/// `GET /v1/analytics/timeseries?range=1h|24h|7d` — Tenant-scoped spend, savings, and Safety Shield analytics.
pub async fn get_analytics_timeseries(
    State(state): State<AppState>,
    Extension(principal): Extension<orbit_core::AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<AnalyticsRangeQuery>,
) -> Result<Json<orbit_protocol::AnalyticsTimeseriesResponse>, ApiError> {
    let rid = req_id(&headers);
    orbit_core::authorize_action(
        &principal,
        &principal.tenant_id,
        orbit_core::AuthAction::ReadState,
    )
    .map_err(|e| ApiError::from_state(e.into(), rid))?;
    let range = q.range.as_deref().unwrap_or("24h");
    let data = state
        .store
        .get_analytics_timeseries(&principal.tenant_id, range)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(orbit_protocol::AnalyticsTimeseriesResponse {
        range: data.range,
        totals: orbit_protocol::AnalyticsTotalsDto {
            spent_measured_nano_usd: data.totals.spent_measured_nano_usd,
            spent_estimated_nano_usd: data.totals.spent_estimated_nano_usd,
            saved_replay_nano_usd: data.totals.saved_replay_nano_usd,
            saved_cache_nano_usd: data.totals.saved_cache_nano_usd,
            total_saved_nano_usd: data.totals.total_saved_nano_usd,
            input_tokens: data.totals.input_tokens,
            output_tokens: data.totals.output_tokens,
            cached_tokens: data.totals.cached_tokens,
            tokens_per_sec_recent: data.totals.tokens_per_sec_recent,
            cost_per_completed_task_nano_usd: data.totals.cost_per_completed_task_nano_usd,
            context_offloaded_bytes: data.totals.context_offloaded_bytes,
            tasks_completed: data.totals.tasks_completed,
            tasks_failed: data.totals.tasks_failed,
            compactions_triggered: data.totals.compactions_triggered,
            compaction_tokens_saved: data.totals.compaction_tokens_saved,
            tool_batches_executed: data.totals.tool_batches_executed,
            tool_batch_items_executed: data.totals.tool_batch_items_executed,
        },
        safety_shield: orbit_protocol::SafetyShieldDto {
            crashes_recovered: data.safety_shield.crashes_recovered,
            outcome_unknown_paused: data.safety_shield.outcome_unknown_paused,
            watchdog_loops_stopped: data.safety_shield.watchdog_loops_stopped,
            taint_blocks: data.safety_shield.taint_blocks,
            mcp_rugpulls_quarantined: data.safety_shield.mcp_rugpulls_quarantined,
            capability_denials: data.safety_shield.capability_denials,
            provider_failovers: data.safety_shield.provider_failovers,
            loops_healed: data.safety_shield.loops_healed,
            steering_interventions: data.safety_shield.steering_interventions,
        },
        buckets: data
            .buckets
            .into_iter()
            .map(|b| orbit_protocol::AnalyticsBucketDto {
                bucket_start: b.bucket_start,
                spent_nano_usd: b.spent_nano_usd,
                saved_nano_usd: b.saved_nano_usd,
                input_tokens: b.input_tokens,
                output_tokens: b.output_tokens,
                tasks_completed: b.tasks_completed,
                tasks_failed: b.tasks_failed,
            })
            .collect(),
        by_provider: data
            .by_provider
            .into_iter()
            .map(|p| orbit_protocol::ProviderUsageDto {
                provider: p.provider,
                calls: p.calls,
                fallbacks: p.fallbacks,
                input_tokens: p.input_tokens,
                output_tokens: p.output_tokens,
                spent_nano_usd: p.spent_nano_usd,
                avg_latency_ms: p.avg_latency_ms,
            })
            .collect(),
        by_model: data
            .by_model
            .into_iter()
            .map(|m| orbit_protocol::ModelUsageDto {
                model: m.model,
                provider: m.provider,
                calls: m.calls,
                input_tokens: m.input_tokens,
                output_tokens: m.output_tokens,
                spent_nano_usd: m.spent_nano_usd,
                cache_hits: m.cache_hits,
                replayed_calls: m.replayed_calls,
            })
            .collect(),
    }))
}

/// `POST /v1/demo/simulate` — Spawns a self-contained `$0` mock multi-agent workflow
/// demonstrating crash recovery, replay savings, and an `OUTCOME_UNKNOWN` approval gate.
pub async fn simulate_demo(
    State(state): State<AppState>,
    Extension(principal): Extension<orbit_core::AuthPrincipal>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<orbit_protocol::DemoSimulationResponse>), ApiError> {
    let rid = req_id(&headers);
    orbit_core::authorize_action(
        &principal,
        &principal.tenant_id,
        orbit_core::AuthAction::SubmitTask,
    )
    .map_err(|e| ApiError::from_state(e.into(), rid))?;

    let now = OffsetDateTime::now_utc();
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let exp = now + time::Duration::hours(24);

    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: orbit_core::Capability::mcp_tool(
                "stripe",
                "charge",
                orbit_core::WildcardPolicy::Deny,
            )
            .map_err(|e| ApiError::from_state(e.into(), rid))?,
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .map_err(|e| ApiError::from_state(e.into(), rid))?;

    state
        .store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".to_string(),
            name: "orbit-demo-swarm".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: ceiling.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .set_agent_tenant(agent_id, "1.0.0", &principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let wf_owner = state
        .store
        .ensure_workflow_for_tenant(wf_id, &principal.tenant_id, &BudgetLimits::default(), now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(&state, &principal, Some(wf_owner), rid)?;

    let specs = [
        (
            "architect",
            serde_json::json!({ "mode": "complete", "role": "architect" }),
            false,
        ),
        (
            "coder",
            serde_json::json!({ "mode": "crash_once", "role": "coder" }),
            false,
        ),
        (
            "reviewer",
            serde_json::json!({ "mode": "complete", "role": "reviewer" }),
            false,
        ),
        (
            "billing_hook",
            serde_json::json!({ "mode": "effect_in_flight_then_crash", "role": "billing_hook" }),
            true,
        ),
    ];

    let mut task_ids = Vec::with_capacity(specs.len());
    for (idx, (role, input_json, needs_mcp)) in specs.into_iter().enumerate() {
        let tid = TaskId::from_uuid(Uuid::new_v4());
        let caps = if needs_mcp {
            ceiling.clone()
        } else {
            CapabilitySet::new()
        };
        let body_bytes = serde_json::to_vec(&input_json).unwrap_or_default();
        let req_digest = ContentDigest::new(orbit_core::sha256_hex(&body_bytes))
            .map_err(|e| ApiError::from_state(e.into(), rid))?;
        state
            .store
            .submit_task(SubmitTaskParams {
                task_id: tid,
                workflow_id: wf_id,
                agent_id,
                agent_version: "1.0.0".to_string(),
                priority: "normal".to_string(),
                idempotency_key: orbit_core::IdempotencyKey::new(format!(
                    "demo-{wf_id}-{role}-{idx}"
                ))
                .map_err(|e| ApiError::from_state(e.into(), rid))?,
                request_digest: req_digest,
                input_json,
                requested_caps: caps,
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: vec![],
                now,
            })
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        state
            .store
            .set_task_tenant(tid, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        state
            .store
            .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        task_ids.push(tid);
    }

    // Record realistic $0 mock telemetry (1 measured call + 1 $0 replay savings + 1 failover event)
    if let Some(&first_tid) = task_ids.first() {
        let _ = state
            .store
            .record_usage(orbit_state::UsageRecordParams {
                record_id: Uuid::new_v4(),
                workflow_id: wf_id,
                task_id: first_tid,
                attempt_epoch: orbit_core::AttemptEpoch::new(1),
                operation_kind: "llm".to_string(),
                provider: "nvidia".to_string(),
                target_name: "nvidia/nemotron-3.5-lightning-30b-a3b".to_string(),
                usage_source: orbit_core::UsageSource::Measured,
                input_tokens: 1_240,
                output_tokens: 480,
                cost_nano_usd: orbit_core::NanoUsd::new(180_000)
                    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?,
                replayed: false,
                kernel_overhead_us: 1_850,
                upstream_latency_ms: 42,
                cache_hit: false,
                fallback_used: false,
                created_at: now,
            })
            .await;
        let _ = state
            .store
            .record_usage(orbit_state::UsageRecordParams {
                record_id: Uuid::new_v4(),
                workflow_id: wf_id,
                task_id: first_tid,
                attempt_epoch: orbit_core::AttemptEpoch::new(1),
                operation_kind: "llm".to_string(),
                provider: "anthropic".to_string(),
                target_name: "claude-sonnet-4-5".to_string(),
                usage_source: orbit_core::UsageSource::Measured,
                input_tokens: 1_850,
                output_tokens: 620,
                cost_nano_usd: orbit_core::NanoUsd::ZERO,
                replayed: true,
                kernel_overhead_us: 410,
                upstream_latency_ms: 0,
                cache_hit: false,
                fallback_used: false,
                created_at: now,
            })
            .await;
        let _ = state
            .store
            .record_tenant_event(
                &principal.tenant_id,
                RecordEventParams {
                    ts: now,
                    workflow_id: wf_id,
                    task_id: Some(first_tid),
                    attempt_epoch: Some(orbit_core::AttemptEpoch::new(1)),
                    execution_mode: ExecutionMode::Live,
                    kind: EventKind::ModelFallbackTriggered,
                    detail: serde_json::json!({
                        "failed_primary": "groq:openai/gpt-oss-120b",
                        "fallback_model": "nvidia/nemotron-3.5-lightning-30b-a3b",
                        "demo": true
                    }),
                },
            )
            .await;
    }

    Ok((
        StatusCode::CREATED,
        Json(orbit_protocol::DemoSimulationResponse {
            workflow_id: wf_id.as_uuid().to_string(),
            task_ids: task_ids.into_iter().map(|t| t.as_uuid().to_string()).collect(),
            message: "Spawned 4-task $0 demo swarm (architect, crash-recovering coder, reviewer, and OUTCOME_UNKNOWN billing hook)".to_string(),
        }),
    ))
}
