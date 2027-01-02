//! HTTP control plane tasks handlers.

use super::*;

/// `POST /v1/agents`
pub async fn register_agent(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RegisterAgentRequest>,
) -> Result<(StatusCode, Json<AgentResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageAgent)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = OffsetDateTime::now_utc();
    let mut ceiling = CapabilitySet::new();
    for g in req.capability_ceiling {
        ceiling
            .insert(CapabilityGrant {
                id: g.grant_id,
                capability: g.capability,
                expires_at: g.expires_at,
                revoked: false,
                bound_params: g.bound_params,
            })
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }

    let spec = AgentSpec {
        agent_id: req.agent_id,
        version: req.version,
        name: req.name,
        runtime: req.runtime,
        entrypoint: req.entrypoint,
        capability_ceiling: ceiling,
        default_budget: req.default_budget,
        checkpoint_schema_version: req.checkpoint_schema_version,
        status: AgentStatus::Active,
        created_at: now,
    };

    let role_card = AgentRoleCard {
        description: req.description,
        skills: req.skills,
        input_schema: req.input_schema,
        output_schema: req.output_schema,
    };

    state
        .store
        .register_agent(&spec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .set_agent_role_card(spec.agent_id, &spec.version, &role_card)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        state
            .store
            .set_agent_tenant(spec.agent_id, &spec.version, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    Ok((
        StatusCode::CREATED,
        Json(agent_to_dto_with_card(spec, Some(role_card))),
    ))
}

/// `GET /v1/agents`
pub async fn list_agents(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListAgentsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let agents = state
        .store
        .list_agents_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let mut out = Vec::with_capacity(agents.len());
    for a in agents {
        let card = state
            .store
            .get_agent_role_card(a.agent_id, &a.version)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        out.push(agent_to_dto_with_card(a, card));
    }

    Ok(Json(ListAgentsResponse { agents: out }))
}

/// `GET /v1/agents/{agent_id}`
pub async fn get_agent(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(agent_id): Path<Uuid>,
) -> Result<Json<ListAgentsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let aid = AgentId::from_uuid(agent_id);
    let agents = state
        .store
        .get_agents_by_id(aid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if agents.is_empty() {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("agent {agent_id} not found")),
            rid,
        ));
    }
    let owner_tenant = state
        .store
        .get_agent_tenant(aid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(&state, &principal, owner_tenant, rid)?;
    let mut out = Vec::with_capacity(agents.len());
    for a in agents {
        let card = state
            .store
            .get_agent_role_card(a.agent_id, &a.version)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        out.push(agent_to_dto_with_card(a, card));
    }
    Ok(Json(ListAgentsResponse { agents: out }))
}

/// `POST /v1/tasks`
pub async fn submit_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SubmitTaskRequest>,
) -> Result<(StatusCode, HeaderMap, Json<TaskResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(reason) = state.ops.drain_mode_reason() {
        return Err(ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiErrorResponse::new("PLATFORM_DRAIN_MODE", reason, true, rid),
        });
    }
    let lic_status = enforce_runtime_license(&state, rid).await?;
    if let Some(max_tasks) = lic_status.max_concurrent_tasks {
        let counts = state
            .store
            .count_running_tasks_grouped()
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        if counts.total_running >= max_tasks {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::LicenseTierRequired {
                    required: format!("max_concurrent_tasks > {max_tasks}"),
                    current: lic_status.tier.as_str().to_string(),
                    feature: "concurrent_tasks".to_string(),
                }),
                rid,
            ));
        }
    }
    let now = OffsetDateTime::now_utc();

    state
        .supervisor
        .check_admission()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    require_workflow_access_or_new(
        &state,
        &principal,
        req.workflow_id,
        AuthAction::SubmitTask,
        rid,
    )
    .await?;

    let mut caps = CapabilitySet::new();
    for g in &req.requested_capabilities {
        caps.insert(CapabilityGrant {
            id: g.grant_id,
            capability: g.capability.clone(),
            expires_at: g.expires_at,
            revoked: false,
            bound_params: g.bound_params.clone(),
        })
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }

    let mut effective_budget = req.budget_override.clone().unwrap_or_default();
    let mut compiled_card_audit: Option<(
        orbit_core::WorkerCardId,
        ContentDigest,
        u64,
        u32,
        orbit_core::WorkspaceEnforcementPolicy,
    )> = None;
    if let Some(card_id) = req.worker_card_id {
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
        if card.status == orbit_core::WorkerCardStatus::Revoked {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::WorkerCardRevoked {
                    card_id: card_id.to_string(),
                    reason: card
                        .revocation_reason
                        .unwrap_or_else(|| "worker card is revoked".to_string()),
                }),
                rid,
            ));
        }
        if let Some(expected) = &req.expected_card_digest {
            if *expected != card.card_digest {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::WorkerCardDigestMismatch {
                        expected: expected.to_string(),
                        actual: card.card_digest.to_string(),
                    }),
                    rid,
                ));
            }
        }
        // Single Source of Truth: card budget cap strictly bounds caller budget_override.
        if let Some(req_cost) = effective_budget.cost_nano_usd {
            if req_cost.as_u64() > card.compiled_policy.budget_cap_nano_usd.as_u64() {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::WorkerCardPolicyViolation {
                        reason: format!(
                            "requested budget {} exceeds card max_budget_nano_usd {}",
                            req_cost.as_u64(),
                            card.compiled_policy.budget_cap_nano_usd.as_u64()
                        ),
                    }),
                    rid,
                ));
            }
        } else {
            effective_budget.cost_nano_usd = Some(card.compiled_policy.budget_cap_nano_usd);
        }
        // Single Source of Truth (HIGH-6): enforce card max_steps via model_calls / tool_calls ceilings.
        let card_max_steps = u64::from(card.compiled_policy.max_steps);
        if let Some(req_mc) = effective_budget.model_calls {
            if req_mc > card_max_steps {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::WorkerCardPolicyViolation {
                        reason: format!(
                            "requested model_calls {req_mc} exceeds card max_steps {card_max_steps}"
                        ),
                    }),
                    rid,
                ));
            }
        } else {
            effective_budget.model_calls = Some(card_max_steps);
        }
        if let Some(req_tc) = effective_budget.tool_calls {
            if req_tc > card_max_steps {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::WorkerCardPolicyViolation {
                        reason: format!(
                            "requested tool_calls {req_tc} exceeds card max_steps {card_max_steps}"
                        ),
                    }),
                    rid,
                ));
            }
        } else {
            effective_budget.tool_calls = Some(card_max_steps);
        }
        // Single Source of Truth: any caller-requested capabilities must be subsumed by compiled card.
        let card_cap_set = card
            .compiled_policy
            .build_capability_set("task-compile", now + time::Duration::days(1))
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        for g in &req.requested_capabilities {
            if matches!(
                card_cap_set.authorize(&g.capability, now),
                orbit_core::AuthorizationDecision::Denied { .. }
            ) {
                return Err(ApiError::from_state(
                    StateError::Core(CoreError::WorkerCardPolicyViolation {
                        reason: format!(
                            "requested capability '{}' exceeds compiled worker card scope",
                            g.capability.canonical()
                        ),
                    }),
                    rid,
                ));
            }
        }
        if req.requested_capabilities.is_empty() {
            caps = card_cap_set;
        }
        compiled_card_audit = Some((
            card.card_id,
            card.card_digest,
            card.version_seq,
            card.compiled_policy.max_steps,
            card.compiled_policy.sandbox_policy,
        ));
    } else if req.expected_card_digest.is_some() {
        return Err(ApiError::from_state(
            StateError::Core(CoreError::WorkerCardInvalid {
                reason: "expected_card_digest requires worker_card_id".to_string(),
            }),
            rid,
        ));
    }

    let canonical_req = serde_json::to_vec(&req)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
    let digest = ContentDigest::new(hex::encode(Sha256::digest(&canonical_req)))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let credit_debit = enforce_and_debit_credits(
        &state,
        &principal.tenant_id,
        orbit_core::MeteredOperation::DurableStep,
        "POST /v1/tasks",
        rid,
    )
    .await?;

    let refund_ref_id = Uuid::new_v4();
    let refund_submit_credit = |err: StateError| {
        let state = state.clone();
        let tenant_id = principal.tenant_id.clone();
        let charged = credit_debit
            .entry
            .as_ref()
            .map(|entry| entry.amount_nano_usd.abs())
            .unwrap_or(0);
        async move {
            if charged > 0 {
                let refund_ref = format!("refund:submit_task:{refund_ref_id}");
                let _ = state
                    .store
                    .credit_tenant_balance_idempotent(
                        &tenant_id,
                        orbit_core::CreditLedgerKind::Refund,
                        charged,
                        Some(&refund_ref),
                        "Refund failed POST /v1/tasks",
                        None,
                        now,
                    )
                    .await;
            }
            ApiError::from_state(err, rid)
        }
    };

    let wf_owner = match state
        .store
        .ensure_workflow_for_tenant(
            req.workflow_id,
            &principal.tenant_id,
            &BudgetLimits::default(),
            now,
        )
        .await
    {
        Ok(owner) => owner,
        Err(e) => return Err(refund_submit_credit(e).await),
    };
    if let Err(err) = enforce_resource_tenant_owner(&state, &principal, Some(wf_owner), rid) {
        if let Some(ref entry) = credit_debit.entry {
            let charged = entry.amount_nano_usd.abs();
            if charged > 0 {
                let refund_ref = format!("refund:submit_task:{refund_ref_id}");
                let _ = state
                    .store
                    .credit_tenant_balance_idempotent(
                        &principal.tenant_id,
                        orbit_core::CreditLedgerKind::Refund,
                        charged,
                        Some(&refund_ref),
                        "Refund failed POST /v1/tasks",
                        None,
                        now,
                    )
                    .await;
            }
        }
        return Err(err);
    }

    if let Some(policy) = req.supervision_policy {
        if let Err(e) = state
            .store
            .set_workflow_supervision_policy(req.workflow_id, policy, now)
            .await
        {
            return Err(refund_submit_credit(e).await);
        }
    }

    let auto_steer_topics: Vec<String> = req
        .auto_steer_topics
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(16)
        .collect();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let stored = match state
        .store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: req.workflow_id,
            agent_id: req.agent_id,
            agent_version: req.agent_version,
            priority: priority_to_str(req.priority).to_string(),
            idempotency_key: req.idempotency_key,
            request_digest: digest,
            input_json: req.input,
            requested_caps: caps,
            budget_limits: effective_budget,
            deadline_at: req.deadline_at,
            required_tags: req.required_tags,
            now,
        })
        .await
    {
        Ok(s) => s,
        Err(e) => return Err(refund_submit_credit(e).await),
    };

    // CodeRabbit #2 + #42: Persist card binding with `?` strictly BEFORE admitting Created -> Queued.
    if let Some((card_id, card_digest, version_seq, max_steps, sandbox_policy)) =
        compiled_card_audit
    {
        if let Err(e) = state
            .store
            .record_event(RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(stored.record.id),
                attempt_epoch: Some(stored.record.attempt_epoch),
                execution_mode: ExecutionMode::Live,
                kind: EventKind::WorkerCardCompiledToTask,
                detail: serde_json::json!({
                    "card_id": card_id,
                    "card_digest": card_digest,
                    "version_seq": version_seq,
                    "max_steps": max_steps,
                    "sandbox_enforcement_policy": sandbox_policy,
                    "audit_probe": false,
                }),
            })
            .await
        {
            return Err(refund_submit_credit(e).await);
        }
    }

    if !auto_steer_topics.is_empty() {
        if let Err(e) = state
            .store
            .set_task_auto_steer_topics(stored.record.id, &auto_steer_topics)
            .await
        {
            return Err(refund_submit_credit(e).await);
        }
    }

    // If newly created, admit immediately to Queued and persist traceparent
    if stored.record.state == TaskState::Created {
        let tp = orbit_observability::inject_current_traceparent().or_else(|| {
            headers
                .get("traceparent")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        });
        if tp.is_some() {
            if let Err(e) = state.store.set_task_traceparent(stored.record.id, tp).await {
                return Err(refund_submit_credit(e).await);
            }
        }
        if let Err(e) = state
            .store
            .transition_task(stored.record.id, TaskTransitionTrigger::Admitted, None, now)
            .await
        {
            return Err(refund_submit_credit(e).await);
        }
        state.supervisor.notify_work();
    }
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        if let Err(e) = state
            .store
            .set_task_tenant(stored.record.id, &principal.tenant_id)
            .await
        {
            return Err(refund_submit_credit(e).await);
        }
    }

    let refreshed = state
        .store
        .get_task(stored.record.id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound("task disappeared".into()), rid)
        })?;

    let mut resp_headers = HeaderMap::new();
    apply_credit_headers_to_map(&mut resp_headers, &credit_debit);
    Ok((
        StatusCode::CREATED,
        resp_headers,
        Json(stored_task_to_dto(refreshed)),
    ))
}

/// Query parameters for `GET /v1/tasks`.
#[derive(Debug, serde::Deserialize)]
pub struct ListTasksQuery {
    pub status: Option<TaskState>,
}

/// `GET /v1/tasks`
pub async fn list_tasks(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(query): Query<ListTasksQuery>,
) -> Result<Json<ListTasksResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let tasks = state
        .store
        .list_tasks_for_tenant(&principal.tenant_id, query.status, 500)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListTasksResponse {
        tasks: tasks.into_iter().map(stored_task_to_dto).collect(),
    }))
}

/// `GET /v1/tasks/{task_id}`
pub async fn get_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let tid = TaskId::from_uuid(task_id);
    let task = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(&state, &principal, owner_tenant, rid)?;
    Ok(Json(stored_task_to_dto(task)))
}

/// `POST /v1/tasks/{task_id}/cancel`
pub async fn cancel_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    Json(req): Json<CancelTaskRequest>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let tid = TaskId::from_uuid(task_id);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(&state, &principal, owner_tenant, rid)?;
    state
        .supervisor
        .cancel_task(tid, req.reason)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let task = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;
    Ok(Json(stored_task_to_dto(task)))
}

/// `GET /v1/executions/{execution_id}`
pub async fn get_execution(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ExecutionResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
    require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
    let task = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("execution {execution_id}")),
                rid,
            )
        })?;

    Ok(Json(ExecutionResponse {
        execution_id,
        task_id: tid,
        attempt_epoch: task.record.attempt_epoch,
        state: task.record.state,
        execution_mode: task.execution_mode,
    }))
}

/// `POST /v1/executions/{execution_id}/replay`
pub async fn replay_execution(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
    Json(req): Json<ReplayTaskRequest>,
) -> Result<(StatusCode, Json<ReplayTaskResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let source_task_id = TaskId::from_uuid(execution_id);
    require_task_access(
        &state,
        &principal,
        source_task_id,
        AuthAction::SubmitTask,
        rid,
    )
    .await?;
    let replay_task_id = TaskId::from_uuid(Uuid::new_v4());

    let idem_key = orbit_core::IdempotencyKey::new(format!("replay-{}", Uuid::new_v4()))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let canonical = serde_json::to_vec(&req)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
    let request_digest = ContentDigest::new(hex::encode(Sha256::digest(&canonical)))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let stored = state
        .store
        .create_replay_task(CreateReplayTaskParams {
            replay_task_id,
            source_task_id,
            mode: req.mode,
            fork_after_step: req.fork_after_step,
            input_override: req.input_override,
            idempotency_key: idem_key,
            request_digest,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .set_task_tenant(stored.record.id, &principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let queued = state
        .store
        .transition_task(stored.record.id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state.supervisor.notify_work();

    Ok((
        StatusCode::CREATED,
        Json(ReplayTaskResponse {
            replay_task_id: queued.id,
            source_task_id,
            mode: stored.execution_mode,
            status: queued.state,
        }),
    ))
}

/// `GET /v1/executions/{execution_id}/events`
pub async fn get_execution_events(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ExecutionEventsResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
    require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
    let events = state
        .store
        .list_events_for_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let items = events.into_iter().map(event_to_dto).collect();

    Ok(Json(ExecutionEventsResponse {
        execution_id,
        events: items,
    }))
}

/// `POST /v1/executions/{execution_id}/checkpoints`
pub async fn submit_checkpoint(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
    Json(req): Json<SubmitCheckpointRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
    require_task_access(
        &state,
        &principal,
        tid,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let now = OffsetDateTime::now_utc();
    let cp = CheckpointRecord {
        task_id: tid,
        step_key: req.step_key,
        attempt_epoch: req.attempt_epoch,
        schema_version: req.schema_version,
        kind: req.kind,
        payload_ref: req.payload_ref,
        payload_digest: req.payload_digest,
        request_digest: req.request_digest,
        cost_nano_usd: req.cost_nano_usd,
        created_at: now,
    };
    state
        .store
        .commit_checkpoint(&cp, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::CREATED)
}

/// `GET /v1/executions/{execution_id}/checkpoints`
pub async fn list_checkpoints(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<Vec<CheckpointDto>>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
    require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
    let cps = state
        .store
        .list_checkpoints(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(
        cps.into_iter()
            .map(|c| CheckpointDto {
                task_id: c.task_id,
                step_key: c.step_key,
                attempt_epoch: c.attempt_epoch,
                schema_version: c.schema_version,
                kind: c.kind,
                payload_ref: c.payload_ref,
                payload_digest: c.payload_digest,
                request_digest: c.request_digest,
                cost_nano_usd: c.cost_nano_usd,
                created_at: c.created_at,
            })
            .collect(),
    ))
}

/// `GET /v1/executions/{execution_id}/effects`
pub async fn list_execution_effects(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ListEffectsResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
    require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
    let effects = state
        .store
        .list_effects_for_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListEffectsResponse {
        effects: effects.into_iter().map(effect_to_response).collect(),
    }))
}

/// `POST /v1/effects/{effect_id}/resolve`
pub async fn resolve_effect(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(effect_id): Path<Uuid>,
    Json(req): Json<ResolveEffectRequest>,
) -> Result<Json<EffectResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let eid = EffectId::from_uuid(effect_id);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ApproveEffect)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(eff) = state
        .store
        .get_effect(eid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        require_task_access(
            &state,
            &principal,
            eff.task_id,
            AuthAction::ApproveEffect,
            rid,
        )
        .await?;
    }

    let trigger = match req.resolved_status {
        ResolvedEffectTarget::Succeeded => EffectTransition::ResolveSucceeded {
            source: req.source,
            receipt_ref: req.receipt_ref,
        },
        ResolvedEffectTarget::FailedSafe => {
            EffectTransition::ResolveFailedSafe { source: req.source }
        }
    };

    let updated = state
        .store
        .transition_effect(eid, None, trigger, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    // If the owning task was PAUSED awaiting resolution and has no other OUTCOME_UNKNOWN effects,
    // resume it (PAUSED -> QUEUED).
    if let Some(task) = state
        .store
        .get_task(updated.task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        if task.record.state == TaskState::Paused {
            let all_effects = state
                .store
                .list_effects_for_task(updated.task_id)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
            let any_unknown = all_effects
                .iter()
                .any(|e| e.status == EffectStatus::OutcomeUnknown);
            if !any_unknown {
                state
                    .store
                    .transition_task(
                        updated.task_id,
                        TaskTransitionTrigger::ResumedFromPause,
                        None,
                        now,
                    )
                    .await
                    .map_err(|e| ApiError::from_state(e, rid))?;
                state.supervisor.notify_work();
            }
        }
    }

    Ok(Json(effect_to_response(updated)))
}

/// `POST /v1/tasks/{task_id}/preempt`
pub async fn preempt_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    body: Option<Json<orbit_protocol::PreemptTaskRequest>>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(task_id);
    require_task_access(&state, &principal, tid, AuthAction::ManageWorker, rid).await?;
    let reason = body
        .map(|b| b.0.reason)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "preempted via HTTP API".to_string());
    let _updated = state
        .supervisor
        .preempt_task(tid, reason)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let stored = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("task {task_id} not found")),
                rid,
            )
        })?;
    Ok(Json(stored_task_to_dto(stored)))
}

/// `POST /v1/tasks/{task_id}/capabilities/{grant_id}/revoke`
pub async fn revoke_capability(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path((task_id, grant_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(task_id);
    require_task_access(&state, &principal, tid, AuthAction::ManageAgent, rid).await?;
    state
        .store
        .revoke_capability_grant(tid, GrantId::from_uuid(grant_id), OffsetDateTime::now_utc())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/workflows/dag` — Atomically validates acyclicity and persists a workflow DAG.
pub async fn submit_dag(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SubmitDagRequest>,
) -> Result<(StatusCode, Json<SubmitDagResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(reason) = state.ops.drain_mode_reason() {
        return Err(ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiErrorResponse::new("PLATFORM_DRAIN_MODE", reason, true, rid),
        });
    }
    let lic_status = enforce_runtime_license(&state, rid).await?;
    if let Some(max_tasks) = lic_status.max_concurrent_tasks {
        let counts = state
            .store
            .count_running_tasks_grouped()
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        if counts.total_running >= max_tasks {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::LicenseTierRequired {
                    required: format!("max_concurrent_tasks > {max_tasks}"),
                    current: lic_status.tier.as_str().to_string(),
                    feature: "concurrent_tasks".to_string(),
                }),
                rid,
            ));
        }
    }
    let now = OffsetDateTime::now_utc();
    let traceparent = orbit_observability::inject_current_traceparent().or_else(|| {
        headers
            .get("traceparent")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    });

    let mut nodes = Vec::with_capacity(req.nodes.len());
    for node in req.nodes {
        let mut caps = CapabilitySet::new();
        for g in &node.requested_capabilities {
            caps.insert(CapabilityGrant {
                id: g.grant_id,
                capability: g.capability.clone(),
                expires_at: g.expires_at,
                revoked: false,
                bound_params: g.bound_params.clone(),
            })
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        }
        let canonical = serde_json::to_vec(&(&req.workflow_id, &node.node_key, &node.input))
            .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
        let digest = ContentDigest::new(hex::encode(Sha256::digest(&canonical)))
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
        let idem_key =
            orbit_core::IdempotencyKey::new(format!("dag-{}-{}", req.workflow_id, node.node_key))
                .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

        nodes.push(DagNodeInsertParams {
            task_id: TaskId::from_uuid(Uuid::new_v4()),
            node_key: node.node_key,
            agent_id: node.agent_id,
            agent_version: node.agent_version,
            priority: priority_to_str(node.priority).to_string(),
            idempotency_key: idem_key,
            request_digest: digest,
            input_json: node.input,
            depends_on: node.depends_on,
            requested_caps: caps,
            budget_limits: node.budget_override.unwrap_or_default(),
            deadline_at: node.deadline_at,
            required_tags: node.required_tags,
        });
    }

    let wf_owner = state
        .store
        .ensure_workflow_for_tenant(
            req.workflow_id,
            &principal.tenant_id,
            &BudgetLimits::default(),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(&state, &principal, Some(wf_owner), rid)?;

    let res = state
        .store
        .submit_dag(SubmitDagParams {
            workflow_id: req.workflow_id,
            failure_policy: req.failure_policy,
            nodes,
            traceparent,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    for tid in res.task_ids_by_node.values() {
        state
            .store
            .set_task_tenant(*tid, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    if let Some(policy) = req.supervision_policy {
        state
            .store
            .set_workflow_supervision_policy(req.workflow_id, policy, now)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    Ok((
        StatusCode::CREATED,
        Json(SubmitDagResponse {
            workflow_id: res.workflow_id,
            task_ids_by_node: res.task_ids_by_node,
            root_task_ids: res.root_task_ids,
            waiting_task_ids: res.waiting_task_ids,
        }),
    ))
}

/// `GET /v1/workflows/{workflow_id}` — Workflow DAG summary (tasks, edges, barriers).
pub async fn get_workflow_summary(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
) -> Result<Json<WorkflowSummaryResponse>, ApiError> {
    let rid = req_id(&headers);
    let wf_id = orbit_core::WorkflowId::from_uuid(workflow_id);
    require_workflow_access(&state, &principal, wf_id, AuthAction::ReadState, rid).await?;
    let summary = state
        .store
        .get_workflow_summary(wf_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("workflow {workflow_id} not found")),
                rid,
            )
        })?;

    Ok(Json(WorkflowSummaryResponse {
        workflow_id: summary.workflow_id,
        failure_policy: summary.failure_policy,
        supervision_policy: summary.supervision_policy,
        tasks: summary.tasks.into_iter().map(stored_task_to_dto).collect(),
        dependencies: summary
            .dependencies
            .into_iter()
            .map(|e| DagEdgeDto {
                task_id: e.task_id,
                depends_on_task_id: e.depends_on_task_id,
                auto_inject_parent_context: true,
            })
            .collect(),
        barriers: summary.barriers.into_iter().map(barrier_to_dto).collect(),
    }))
}

/// `POST /v1/tasks/{task_id}/children` — Dynamic child spawn with capability attenuation & taint inheritance.
pub async fn spawn_child_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(parent_task_id): Path<Uuid>,
    Json(req): Json<SpawnChildTaskRequest>,
) -> Result<(StatusCode, Json<TaskResponse>), ApiError> {
    let rid = req_id(&headers);
    let parent_tid = TaskId::from_uuid(parent_task_id);
    require_task_access(
        &state,
        &principal,
        parent_tid,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let now = OffsetDateTime::now_utc();
    let parent_epoch = extract_epoch_header(&headers, rid)?;

    state
        .supervisor
        .check_admission()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let canonical = serde_json::to_vec(&req)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
    let digest = ContentDigest::new(hex::encode(Sha256::digest(&canonical)))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let grant_specs = req
        .requested_capabilities
        .into_iter()
        .map(|g| (g.grant_id, g.capability, g.expires_at))
        .collect();
    let traceparent = orbit_observability::inject_current_traceparent().or_else(|| {
        headers
            .get("traceparent")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    });

    let stored = state
        .store
        .spawn_child_task(SpawnChildParams {
            child_task_id: TaskId::from_uuid(Uuid::new_v4()),
            parent_task_id: parent_tid,
            parent_epoch,
            agent_id: req.agent_id,
            agent_version: req.agent_version,
            priority: priority_to_str(req.priority).to_string(),
            idempotency_key: req.idempotency_key,
            request_digest: digest,
            input_json: req.input,
            requested_grant_specs: grant_specs,
            budget_limits: req.budget_override.unwrap_or_default(),
            deadline_at: req.deadline_at,
            required_tags: req.required_tags,
            traceparent,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .set_task_tenant(stored.record.id, &principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(stored_task_to_dto(stored))))
}

pub(super) fn steering_record_to_dto(
    r: orbit_state::SteeringDirectiveRecord,
) -> orbit_protocol::SteeringDirectiveDto {
    use time::format_description::well_known::Rfc3339;
    orbit_protocol::SteeringDirectiveDto {
        directive_id: r.directive_id.to_string(),
        task_id: r.task_id.to_string(),
        source: r.source,
        actor: r.actor,
        message: r.message,
        status: r.status,
        persistent: r.persistent,
        created_at: r.created_at.format(&Rfc3339).unwrap_or_default(),
        consumed_at: r.consumed_at.and_then(|ts| ts.format(&Rfc3339).ok()),
        consumed_attempt_epoch: r.consumed_attempt_epoch,
    }
}

/// `POST /v1/tasks/{task_id}/steer` — Enqueue a live human steering directive for a task.
pub async fn steer_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    Json(req): Json<orbit_protocol::SteerTaskRequest>,
) -> Result<(StatusCode, Json<orbit_protocol::SteeringDirectiveDto>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let trimmed = req.message.trim();
    if trimmed.is_empty() || req.message.len() > 4096 {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(
                "INVALID_STEERING_MESSAGE",
                "steering message must be 1..=4096 bytes and non-empty",
                false,
                rid,
            ),
        });
    }

    let tid = TaskId::from_uuid(task_id);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if owner_tenant.as_ref() != Some(&principal.tenant_id) {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("task {task_id}")),
            rid,
        ));
    }

    let stored = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;

    if matches!(
        stored.record.state,
        orbit_core::TaskState::Completed
            | orbit_core::TaskState::Failed
            | orbit_core::TaskState::Cancelled
    ) {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            body: ApiErrorResponse::new(
                "TASK_TERMINAL",
                format!(
                    "cannot steer terminal task in state {:?}",
                    stored.record.state
                ),
                false,
                rid,
            ),
        });
    }

    let now = OffsetDateTime::now_utc();
    let rec = state
        .store
        .enqueue_steering_directive(orbit_state::CreateSteeringDirectiveParams {
            tenant_id: principal.tenant_id.clone(),
            task_id: tid,
            source: "human".to_string(),
            actor: principal.subject.clone(),
            message: trimmed.to_string(),
            persistent: req.persistent,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let _ = state
        .store
        .record_tenant_event(
            &principal.tenant_id,
            RecordEventParams {
                ts: now,
                workflow_id: stored.record.workflow_id,
                task_id: Some(tid),
                attempt_epoch: Some(stored.record.attempt_epoch),
                execution_mode: stored.execution_mode,
                kind: EventKind::TaskSteered,
                detail: serde_json::json!({
                    "directive_id": rec.directive_id,
                    "source": rec.source,
                    "actor": rec.actor,
                    "status": "pending",
                    "persistent": rec.persistent,
                    "priority": req.priority,
                }),
            },
        )
        .await;

    Ok((StatusCode::CREATED, Json(steering_record_to_dto(rec))))
}

/// `GET /v1/tasks/{task_id}/steering` — List durable steering directives for a task.
pub async fn list_task_steering(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
) -> Result<Json<orbit_protocol::ListSteeringResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let tid = TaskId::from_uuid(task_id);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if owner_tenant.as_ref() != Some(&principal.tenant_id) {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("task {task_id}")),
            rid,
        ));
    }

    let rows = state
        .store
        .list_steering_directives(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(orbit_protocol::ListSteeringResponse {
        task_id: tid.to_string(),
        directives: rows.into_iter().map(steering_record_to_dto).collect(),
    }))
}

/// `DELETE /v1/tasks/{task_id}/steer/{directive_id}` — Unpin/clear a persistent or pending steering directive.
pub async fn clear_task_steering(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path((task_id, directive_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<orbit_protocol::ClearSteeringResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let tid = TaskId::from_uuid(task_id);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if owner_tenant.as_ref() != Some(&principal.tenant_id) {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("task {task_id}")),
            rid,
        ));
    }

    let now = OffsetDateTime::now_utc();
    let cleared = state
        .store
        .clear_persistent_steering(&principal.tenant_id, tid, directive_id, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if !cleared {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("steering directive {directive_id}")),
            rid,
        ));
    }

    Ok(Json(orbit_protocol::ClearSteeringResponse {
        task_id: tid.to_string(),
        directive_id: directive_id.to_string(),
        cleared: true,
    }))
}

fn verify_worker_callback_scope(
    principal: &AuthPrincipal,
    task_id: Uuid,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    if principal.roles.contains(&Role::Worker) {
        let expected_subject = format!("worker:task:{task_id}");
        if principal.subject != expected_subject {
            return Err(ApiError {
                status: StatusCode::FORBIDDEN,
                body: ApiErrorResponse::new(
                    "FORBIDDEN",
                    "worker token is scoped to a different task",
                    false,
                    rid,
                ),
            });
        }
        return Ok(());
    }
    authorize_action(principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))
}

/// `POST /v1/tasks/{task_id}/worker-complete` — Fenced completion callback for async `http_push` workers.
pub async fn worker_complete(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    Json(req): Json<orbit_protocol::WorkerCompleteRequest>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    verify_worker_callback_scope(&principal, task_id, rid)?;

    let tid = TaskId::from_uuid(task_id);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if owner_tenant.as_ref() != Some(&principal.tenant_id) {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("task {task_id}")),
            rid,
        ));
    }

    let now = state.supervisor.clock().now();
    let _ = state
        .store
        .complete_task_fenced(tid, AttemptEpoch::new(req.attempt_epoch), req.output, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let stored = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;

    // Automatically inject upstream parent output & monotonic taint into any newly-ready DAG children.
    let _ = inject_dag_child_contexts(&state, stored.record.workflow_id, now).await;

    Ok(Json(stored_task_to_dto(stored)))
}

/// `POST /v1/tasks/{task_id}/worker-fail` — Fenced failure/recovery callback for async `http_push` workers.
pub async fn worker_fail(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    Json(req): Json<orbit_protocol::WorkerFailRequest>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    verify_worker_callback_scope(&principal, task_id, rid)?;

    let tid = TaskId::from_uuid(task_id);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if owner_tenant.as_ref() != Some(&principal.tenant_id) {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("task {task_id}")),
            rid,
        ));
    }

    let presented = AttemptEpoch::new(req.attempt_epoch);
    let now = state.supervisor.clock().now();
    if !req.retryable {
        let _ = state
            .store
            .transition_task(
                tid,
                TaskTransitionTrigger::Failed { reason: req.error },
                Some(presented),
                now,
            )
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        let stored = state
            .store
            .get_task(tid)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
            })?;
        return Ok(Json(stored_task_to_dto(stored)));
    }

    let _ = state
        .store
        .transition_task(
            tid,
            TaskTransitionTrigger::RecoveryTriggered {
                reason: req.error.clone(),
            },
            Some(presented),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let has_unknown = state
        .store
        .list_effects_for_task(tid)
        .await
        .map(|effs| {
            effs.iter()
                .any(|e| e.status == orbit_core::EffectStatus::OutcomeUnknown)
        })
        .unwrap_or(true);

    let next_trigger = if has_unknown {
        TaskTransitionTrigger::RecoveryRequiresApproval {
            reason: "INV-05: OUTCOME_UNKNOWN external effect blocks auto-retry".to_string(),
        }
    } else {
        TaskTransitionTrigger::RecoveryReadyToRequeue
    };
    let _ = state
        .store
        .transition_task(tid, next_trigger, None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let stored = state
        .store
        .get_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound(format!("task {task_id}")), rid)
        })?;
    Ok(Json(stored_task_to_dto(stored)))
}
