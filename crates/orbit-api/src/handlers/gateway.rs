//! HTTP control plane gateway handlers.

use super::*;

/// Deterministic UUIDv5-style identifier from SHA-256 of `label`.
fn deterministic_uuid(label: &str) -> Uuid {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(label.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Resolves `(task_id, attempt_epoch)` for a gateway call.
///
/// - Managed workers passing `X-Orbit-Task-Id` keep strict `INV-02` / `INV-03` / `INV-06` checks.
/// - Bare OpenAI-style drop-in callers authenticated with `Bearer orb_...` (no `X-Orbit-Task-Id`)
///   use an isolated per-tenant synthetic carrier task so drop-in routing, BYOK vault lookup,
///   P1 budgets/pinning, PII scrubbing, and P2 handoffs work with zero task headers.
async fn resolve_task_or_dropin_context(
    state: &AppState,
    principal: &AuthPrincipal,
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<(TaskId, AttemptEpoch, bool), ApiError> {
    if headers.contains_key("x-orbit-task-id") {
        let task_id = extract_task_header(headers, rid)?;
        require_task_access(
            state,
            principal,
            task_id,
            caller_action(principal, AuthAction::SubmitTask),
            rid,
        )
        .await?;
        let attempt_epoch = extract_epoch_header(headers, rid)?;
        return Ok((task_id, attempt_epoch, false));
    }

    let tid_str = principal.tenant_id.as_str();
    // Allocate a unique synthetic carrier task per bare drop-in request so concurrent
    // calls (and streaming + non-streaming bursts) NEVER race on a shared task's
    // attempt_epoch (eliminating HTTP 409 STALE_EPOCH under concurrent cold bursts).
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    let now = state.ops.clock.now();
    let agent_id = AgentId::from_uuid(deterministic_uuid(&format!("orbit-dropin-agent:{tid_str}")));
    let wf_id = WorkflowId::from_uuid(deterministic_uuid(&format!("orbit-dropin-wf:{tid_str}")));
    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(deterministic_uuid(&format!("orbit-dropin-grant:{tid_str}"))),
            capability: orbit_core::Capability::Llm {
                model: "*".to_string(),
            },
            expires_at: now + time::Duration::days(3650),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let dropin_budget = BudgetLimits::default();
    let spec = AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "orbit-dropin-gateway".to_string(),
        runtime: "http".to_string(),
        entrypoint: "dropin_gateway".to_string(),
        capability_ceiling: ceiling.clone(),
        default_budget: dropin_budget.clone(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: now,
    };
    let _ = state.store.register_agent(&spec).await;
    if tid_str != DEFAULT_TENANT_ID {
        let _ = state
            .store
            .set_agent_tenant(agent_id, "1.0.0", &principal.tenant_id)
            .await;
    }
    let _ = state
        .store
        .ensure_workflow_for_tenant(wf_id, &principal.tenant_id, &dropin_budget, now)
        .await;

    let idem = orbit_core::IdempotencyKey::new(format!("dropin-carrier:{task_id}"))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let digest_hex = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(tid_str.as_bytes()))
    };
    let req_digest = ContentDigest::new(digest_hex)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let mut task_caps = CapabilitySet::new();
    task_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: orbit_core::Capability::Llm {
                model: "*".to_string(),
            },
            // Short 1h TTL guarantees task_grant.expires_at <= agent_ceiling.expires_at
            // even for already-persisted drop-in agents registered days earlier (INV-06).
            expires_at: now + time::Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    state
        .store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: idem,
            request_digest: req_digest,
            input_json: serde_json::json!({"dropin": true}),
            requested_caps: task_caps,
            budget_limits: dropin_budget,
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if tid_str != DEFAULT_TENANT_ID {
        let _ = state
            .store
            .set_task_tenant(task_id, &principal.tenant_id)
            .await;
    }
    let _ = state
        .store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Admitted,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await;
    let rec = state
        .store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((task_id, rec.attempt_epoch, true))
}

/// RAII finalizer for synthetic bare drop-in carrier tasks.
///
/// Bare drop-in calls allocate a unique synthetic `TaskId` in `Running` so concurrent
/// requests never race on `attempt_epoch`. This guard guarantees the synthetic task
/// always transitions out of `Running` (`Completed` on success, `Failed` on error,
/// early return, or stream client disconnect) so it can never leak a concurrency slot
/// against `max_global_concurrency` / `max_tenant_concurrency`.
struct DropinTaskGuard {
    state: AppState,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    active: bool,
}

impl DropinTaskGuard {
    fn new(state: AppState, task_id: TaskId, attempt_epoch: AttemptEpoch, is_dropin: bool) -> Self {
        Self {
            state,
            task_id,
            attempt_epoch,
            active: is_dropin,
        }
    }

    async fn complete(mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let now = self.state.ops.clock.now();
        let _ = self
            .state
            .store
            .transition_task(
                self.task_id,
                orbit_core::TaskTransitionTrigger::Completed,
                Some(self.attempt_epoch),
                now,
            )
            .await;
    }

    async fn fail(mut self, reason: impl Into<String>) {
        if !self.active {
            return;
        }
        self.active = false;
        let now = self.state.ops.clock.now();
        let _ = self
            .state
            .store
            .transition_task(
                self.task_id,
                orbit_core::TaskTransitionTrigger::Failed {
                    reason: reason.into(),
                },
                Some(self.attempt_epoch),
                now,
            )
            .await;
    }
}

impl Drop for DropinTaskGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let state = self.state.clone();
        let task_id = self.task_id;
        let attempt_epoch = self.attempt_epoch;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let now = state.ops.clock.now();
                let _ = state
                    .store
                    .transition_task(
                        task_id,
                        orbit_core::TaskTransitionTrigger::Failed {
                            reason: "dropin_dropped".to_string(),
                        },
                        Some(attempt_epoch),
                        now,
                    )
                    .await;
            });
        }
    }
}

/// Resolves the active project for a gateway request, enforcing locked `orb_...` key scope.
async fn record_project_fail_fast_event(
    state: &AppState,
    principal: &AuthPrincipal,
    project_id: Option<String>,
    model: &str,
    status_code: i32,
    error_code: &str,
    outcome: &str,
) {
    let api_key_id = principal
        .subject
        .strip_prefix("key:")
        .and_then(|s| Uuid::parse_str(s).ok())
        .map(|u| u.to_string());
    let _ = state
        .store
        .record_gateway_usage_event(orbit_state::RecordGatewayUsageEventParams {
            id: format!("gwu_{}", Uuid::new_v4().simple()),
            tenant_id: principal.tenant_id.clone(),
            project_id,
            api_key_id,
            provider_key_id: None,
            provider_key_name: None,
            provider: "orbit".to_string(),
            model: model.to_string(),
            status_code,
            outcome: outcome.to_string(),
            failover_attempts: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            tokens_exact: true,
            estimated_provider_cost_nano_usd: 0,
            orbit_fee_nano_usd: 0,
            saved_nano_usd: 0,
            latency_ms: 0,
            task_id: None,
            attempt_epoch: None,
            error_code: Some(error_code.to_string()),
            created_at: state.ops.clock.now(),
        })
        .await;
}

async fn resolve_gateway_project(
    state: &AppState,
    principal: &AuthPrincipal,
    headers: &HeaderMap,
    body: &serde_json::Value,
    rid: Option<Uuid>,
) -> Result<Option<orbit_core::ProjectRecord>, ApiError> {
    let requested_project = headers
        .get("x-orbit-project")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            body.get("project_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });

    let locked_project_id = if principal.auth_method != orbit_core::AuthMethod::Local {
        principal.project_id.as_ref()
    } else {
        None
    };

    if let Some(locked_pid) = locked_project_id {
        let locked_proj = state
            .store
            .get_tenant_project(&principal.tenant_id, locked_pid.as_str())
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
        if let Some(ref req_proj) = requested_project {
            if req_proj != &locked_proj.project_id && req_proj != &locked_proj.slug {
                let requested_model = body
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let failure = orbit_core::GatewayRouteFailure {
                    code: orbit_core::GatewayRouteFailureCode::ProjectScopeMismatch,
                    param: "X-Orbit-Project".to_string(),
                    message: format!(
                        "This API key is locked to project '{}' and cannot access project '{req_proj}'. No upstream call was made ($0.00 charged).",
                        locked_proj.slug
                    ),
                    requested_model,
                    resolved_provider: "unknown".to_string(),
                    project: Some(locked_proj.slug.clone()),
                    available_providers: Vec::new(),
                    available_key_names: Vec::new(),
                    pinned_key_names: Vec::new(),
                    configured_roles: Vec::new(),
                    suggested_fixes: vec![
                        format!("Use 'X-Orbit-Project: {}' or omit the header.", locked_proj.slug),
                        "Or use a shared workspace ORBIT API key.".to_string(),
                    ],
                };
                record_project_fail_fast_event(
                    state,
                    principal,
                    Some(locked_proj.project_id.clone()),
                    &failure.requested_model,
                    403,
                    "PROJECT_SCOPE_MISMATCH",
                    "blocked_config",
                )
                .await;
                return Err(ApiError::from_gateway(
                    GatewayError::Configuration {
                        status: 403,
                        body: Box::new(orbit_protocol::GatewayErrorResponse::from_route_failure(
                            &failure,
                        )),
                    },
                    rid,
                ));
            }
        }
        Ok(Some(locked_proj))
    } else if let Some(ref req_proj) = requested_project {
        let proj = state
            .store
            .get_tenant_project(&principal.tenant_id, req_proj)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
            .ok_or_else(|| {
                ApiError::from_state(
                    StateError::Core(CoreError::ProjectNotFound {
                        project_ref: req_proj.clone(),
                    }),
                    rid,
                )
            })?;
        Ok(Some(proj))
    } else {
        Ok(None)
    }
}

fn extract_role_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-orbit-role")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn extract_ephemeral_keys(
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<Option<orbit_core::EphemeralProviderKeys>, ApiError> {
    let raw_key = headers
        .get("x-orbit-provider-key")
        .map(|v| {
            v.to_str()
                .map_err(|_| orbit_core::EphemeralKeyError::InvalidKey)
        })
        .transpose()
        .map_err(|e| ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(e.code(), e.to_string(), false, rid),
        })?;
    let raw_provider = headers
        .get("x-orbit-provider")
        .map(|v| {
            v.to_str()
                .map_err(|_| orbit_core::EphemeralKeyError::InvalidKey)
        })
        .transpose()
        .map_err(|e| ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(e.code(), e.to_string(), false, rid),
        })?;
    let raw_keys_json = headers
        .get("x-orbit-provider-keys")
        .map(|v| {
            v.to_str()
                .map_err(|_| orbit_core::EphemeralKeyError::InvalidKeyMap)
        })
        .transpose()
        .map_err(|e| ApiError {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorResponse::new(e.code(), e.to_string(), false, rid),
        })?;
    orbit_core::parse_ephemeral_provider_keys(raw_key, raw_provider, raw_keys_json).map_err(|e| {
        ApiError {
            status: StatusCode::from_u16(e.status_code()).unwrap_or(StatusCode::BAD_REQUEST),
            body: ApiErrorResponse::new(e.code(), e.to_string(), false, rid),
        }
    })
}

fn extract_context_from_header(
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<Vec<String>, ApiError> {
    let Some(raw) = headers
        .get("x-orbit-context-from")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(Vec::new());
    };
    orbit_core::parse_context_from_header(raw)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))
}

fn stamp_handoff_headers(
    resp: &mut Response,
    run_id: Option<&str>,
    context_applied: &[String],
    context_taint: &orbit_core::TaintState,
) {
    if let Some(id) = run_id {
        if let Ok(val) = axum::http::HeaderValue::from_str(id) {
            resp.headers_mut().insert("x-orbit-run-id", val);
        }
    }
    if !context_applied.is_empty() {
        let joined = context_applied.join(",");
        if let Ok(val) = axum::http::HeaderValue::from_str(&joined) {
            resp.headers_mut().insert("x-orbit-context-applied", val);
        }
    }
    if context_taint.is_tainted() {
        let taint_str = match context_taint {
            orbit_core::TaintState::Tainted { sources } => {
                format!("tainted:{}", sources.join(","))
            }
            orbit_core::TaintState::TaintedConfidential { sources } => {
                format!("tainted_confidential:{}", sources.join(","))
            }
            orbit_core::TaintState::Confidential => "confidential".to_string(),
            orbit_core::TaintState::Clean => "clean".to_string(),
        };
        if let Ok(val) = axum::http::HeaderValue::from_str(&taint_str) {
            resp.headers_mut().insert("x-orbit-context-taint", val);
        }
    }
}

fn gateway_run_to_dto(r: orbit_core::GatewayRunHandoffRecord) -> orbit_protocol::GatewayRunDto {
    orbit_protocol::GatewayRunDto {
        run_id: r.run_id,
        tenant_id: r.tenant_id.as_str().to_string(),
        project_id: r.project_id,
        role: r.role,
        selected_key_name: r.selected_key_name,
        selected_provider: r.selected_provider,
        selected_model: r.selected_model,
        parent_run_ids: r.parent_run_ids,
        summary_text: r.summary_text,
        artifact_digest: r.artifact_digest.map(|d| d.as_str().to_string()),
        payload_bytes: r.payload_bytes,
        taint_state: r.taint_state,
        created_at: r
            .created_at
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        expires_at: r
            .expires_at
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
    }
}

fn apply_project_default_model(
    body: &mut serde_json::Value,
    project: Option<&orbit_core::ProjectRecord>,
    role_header: Option<&str>,
) {
    let Some(proj) = project else {
        return;
    };
    let current_model = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !current_model.is_empty() && !current_model.eq_ignore_ascii_case("auto") {
        return;
    }

    let role_default = role_header
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .and_then(|role| {
            let cfg = proj.routing_config_json.as_deref().and_then(|raw| {
                serde_json::from_str::<orbit_core::ProjectRoutingConfig>(raw).ok()
            })?;
            let target = cfg
                .role_routes
                .get(&role.to_ascii_lowercase())
                .or_else(|| cfg.role_routes.get(role))?;
            target.default_model.clone()
        });

    let chosen = role_default.or_else(|| proj.default_model.clone());
    if let Some(model_str) = chosen {
        let trimmed = model_str.trim();
        if !trimmed.is_empty() {
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "model".to_string(),
                    serde_json::Value::String(trimmed.to_string()),
                );
            }
        }
    }
}

async fn refund_on_fail_fast(
    state: &AppState,
    tenant_id: &TenantId,
    credit_debit: &orbit_state::CreditDebitResult,
    status_code: u16,
) -> bool {
    let is_fail_fast = matches!(
        status_code,
        400 | 403 | 404 | 409 | 410 | 422 | 429 | 502 | 503
    );
    if !is_fail_fast {
        return false;
    }
    let charged = credit_debit
        .entry
        .as_ref()
        .map(|entry| entry.amount_nano_usd.abs())
        .unwrap_or(0);
    if charged > 0 {
        let refund_ref = format!("refund:fail_fast:{}", Uuid::new_v4().simple());
        let _ = state
            .store
            .credit_tenant_balance_idempotent(
                tenant_id,
                orbit_core::CreditLedgerKind::Refund,
                charged,
                Some(&refund_ref),
                "Refund fail-fast gateway rejection ($0.00 charged)",
                None,
                state.ops.clock.now(),
            )
            .await;
    }
    true
}

async fn refund_on_replay(
    state: &AppState,
    tenant_id: &TenantId,
    resolved_project: Option<&orbit_core::ProjectRecord>,
    credit_debit: &mut orbit_state::CreditDebitResult,
    call_cost: i64,
) {
    let now = state.ops.clock.now();
    if let Some(proj) = resolved_project {
        let _ = state
            .store
            .settle_project_daily_budget(tenant_id, &proj.project_id, call_cost, 0, now)
            .await;
    }
    let charged = credit_debit
        .entry
        .as_ref()
        .map(|entry| entry.amount_nano_usd.abs())
        .unwrap_or(0);
    if charged > 0 {
        let refund_ref = format!("refund:replay:{}", Uuid::new_v4().simple());
        if let Ok(topup) = state
            .store
            .credit_tenant_balance_idempotent(
                tenant_id,
                orbit_core::CreditLedgerKind::Refund,
                charged,
                Some(&refund_ref),
                "Refund replayed LLM checkpoint ($0.00 charged)",
                None,
                now,
            )
            .await
        {
            credit_debit.account = topup.account;
        }
    }
}

/// `POST /v1/llm/chat/completions` — OpenAI-compatible mandatory LLM syscall gateway.
pub async fn llm_chat_completions(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(mut body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let _ = enforce_runtime_license(&state, rid).await?;
    let resolved_project =
        resolve_gateway_project(&state, &principal, &headers, &body, rid).await?;
    let role_header = extract_role_header(&headers);
    let context_from = extract_context_from_header(&headers, rid)?;
    let ephemeral_keys = extract_ephemeral_keys(&headers, rid)?;
    let raw_requested_model = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let locked_project_id_ctx = if principal.auth_method != orbit_core::AuthMethod::Local {
        principal
            .project_id
            .as_ref()
            .map(|p| p.as_str().to_string())
    } else {
        None
    };

    if let Some(ref proj) = resolved_project {
        let call_cost = state
            .ops
            .credit_pricing_snapshot()
            .cost_for(orbit_core::MeteredOperation::GatewayCall);
        let now = state.ops.clock.now();
        if let Err(e) = state
            .store
            .reserve_project_daily_budget(&principal.tenant_id, &proj.project_id, call_cost, now)
            .await
        {
            let api_err = ApiError::from_state(e, rid);
            let req_model_early = body
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            record_project_fail_fast_event(
                &state,
                &principal,
                Some(proj.project_id.clone()),
                req_model_early,
                i32::from(api_err.status.as_u16()),
                &api_err.body.code,
                if api_err.status == StatusCode::PAYMENT_REQUIRED {
                    "blocked_budget"
                } else {
                    "blocked_config"
                },
            )
            .await;
            return Err(api_err);
        }
    }

    let call_cost = state
        .ops
        .credit_pricing_snapshot()
        .cost_for(orbit_core::MeteredOperation::GatewayCall);
    let mut credit_debit = match enforce_and_debit_credits(
        &state,
        &principal.tenant_id,
        orbit_core::MeteredOperation::GatewayCall,
        "POST /v1/chat/completions",
        rid,
    )
    .await
    {
        Ok(debit) => debit,
        Err(api_err) => {
            let req_model_early = body
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            record_project_fail_fast_event(
                &state,
                &principal,
                resolved_project.as_ref().map(|p| p.project_id.clone()),
                req_model_early,
                i32::from(api_err.status.as_u16()),
                &api_err.body.code,
                if api_err.status == StatusCode::PAYMENT_REQUIRED {
                    "blocked_budget"
                } else {
                    "blocked_config"
                },
            )
            .await;
            return Err(api_err);
        }
    };

    let api_key_id_opt = principal
        .subject
        .strip_prefix("key:")
        .and_then(|s| Uuid::parse_str(s).ok());
    if let Some(kid) = api_key_id_opt {
        let _ = state
            .store
            .touch_api_key_usage(kid, state.ops.clock.now())
            .await;
    }
    apply_project_default_model(&mut body, resolved_project.as_ref(), role_header.as_deref());
    let req_model_label = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();

    let Some(gw) = state.gateway.as_ref() else {
        let api_err = ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        );
        let _ = refund_on_fail_fast(
            &state,
            &principal.tenant_id,
            &credit_debit,
            api_err.status.as_u16(),
        )
        .await;
        return Err(api_err);
    };

    let (task_id, attempt_epoch, is_dropin) =
        resolve_task_or_dropin_context(&state, &principal, &headers, rid).await?;
    let dropin_guard = DropinTaskGuard::new(state.clone(), task_id, attempt_epoch, is_dropin);

    let project_ctx = if is_dropin
        || resolved_project.is_some()
        || role_header.is_some()
        || !context_from.is_empty()
        || ephemeral_keys.is_some()
    {
        Some(orbit_gateway::ProjectDispatchContext {
            project_id: resolved_project.as_ref().map(|p| p.project_id.clone()),
            pinned_provider_key_ids: resolved_project
                .as_ref()
                .and_then(|p| p.pinned_provider_key_ids.clone()),
            project: resolved_project.clone(),
            role_header: role_header.clone(),
            context_from: context_from.clone(),
            locked_project_id: locked_project_id_ctx.clone(),
            is_dropin_carrier: is_dropin,
            ephemeral_keys,
            raw_requested_model,
        })
    } else {
        None
    };

    let step_key = headers
        .get("x-orbit-step-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| body.get("step_key").and_then(|v| v.as_str()))
        .map(StepKey::new)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let priority = headers
        .get("x-orbit-priority")
        .and_then(|v| v.to_str().ok())
        .map(priority_from_str)
        .unwrap_or(TaskPriority::Normal);

    let wants_stream = body.get("stream").and_then(|v| v.as_bool()) == Some(true);
    if wants_stream {
        let stream_res = match gw
            .chat_completions_stream_with_project(
                LlmProxyRequest {
                    task_id,
                    attempt_epoch,
                    step_key,
                    priority,
                    body,
                },
                project_ctx,
            )
            .await
        {
            Ok(res) => res,
            Err(e) => {
                let api_err = ApiError::from_gateway(e, rid);
                let is_ff = refund_on_fail_fast(
                    &state,
                    &principal.tenant_id,
                    &credit_debit,
                    api_err.status.as_u16(),
                )
                .await;
                record_project_fail_fast_event(
                    &state,
                    &principal,
                    resolved_project.as_ref().map(|p| p.project_id.clone()),
                    &req_model_label,
                    i32::from(api_err.status.as_u16()),
                    &api_err.body.code,
                    if is_ff {
                        "blocked_config"
                    } else {
                        "upstream_error"
                    },
                )
                .await;
                dropin_guard.fail(api_err.body.code.clone()).await;
                return Err(api_err);
            }
        };

        let mut upstream_rx = stream_res.rx;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<axum::body::Bytes, std::io::Error>>(32);
        tokio::spawn(async move {
            let mut failed_reason: Option<String> = None;
            while let Some(item) = upstream_rx.recv().await {
                match item {
                    Ok(bytes) => {
                        if tx.send(Ok(bytes)).await.is_err() {
                            failed_reason = Some("dropin_client_disconnected".to_string());
                            break;
                        }
                    }
                    Err(err) => {
                        failed_reason = Some(format!("dropin_stream_error: {err}"));
                        let _ = tx.send(Err(std::io::Error::other(err))).await;
                        break;
                    }
                }
            }
            if let Some(reason) = failed_reason {
                dropin_guard.fail(reason).await;
            } else {
                dropin_guard.complete().await;
            }
        });
        let byte_stream = tokio_stream::wrappers::ReceiverStream::new(rx);
        let mut resp = Response::new(axum::body::Body::from_stream(byte_stream));
        *resp.status_mut() = StatusCode::OK;
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/event-stream; charset=utf-8"),
        );
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        );
        if let Ok(val) =
            axum::http::HeaderValue::from_str(if stream_res.replayed { "true" } else { "false" })
        {
            resp.headers_mut().insert("x-orbit-replayed", val);
        }
        if stream_res.replayed {
            refund_on_replay(
                &state,
                &principal.tenant_id,
                resolved_project.as_ref(),
                &mut credit_debit,
                call_cost,
            )
            .await;
        }
        stamp_handoff_headers(
            &mut resp,
            stream_res.run_id.as_deref(),
            &stream_res.context_applied,
            &stream_res.context_taint,
        );
        if let Ok(val) = axum::http::HeaderValue::from_str(if stream_res.cache_hit {
            "true"
        } else {
            "false"
        }) {
            resp.headers_mut().insert("x-orbit-cache-hit", val);
        }
        if let Ok(val) = axum::http::HeaderValue::from_str(if stream_res.fallback_used {
            "true"
        } else {
            "false"
        }) {
            resp.headers_mut().insert("x-orbit-fallback-used", val);
        }
        if let Some(ref proj) = resolved_project {
            if let Ok(val) = axum::http::HeaderValue::from_str(&proj.slug) {
                resp.headers_mut().insert("x-orbit-project", val);
            }
        }
        if let Ok(val) = axum::http::HeaderValue::from_str(&stream_res.selected_model) {
            resp.headers_mut().insert("x-orbit-selected-model", val);
        }
        if stream_res.budget_downgraded {
            resp.headers_mut().insert(
                "x-orbit-budget-downgraded",
                axum::http::HeaderValue::from_static("true"),
            );
            if let Ok(val) = axum::http::HeaderValue::from_str(&stream_res.selected_model) {
                resp.headers_mut().insert("x-orbit-routed-model", val);
            }
        }
        if let Some(ref key_name) = stream_res.key_name_used {
            if let Ok(val) = axum::http::HeaderValue::from_str(key_name) {
                resp.headers_mut().insert("x-orbit-selected-key-name", val);
            }
        }
        if let Ok(val) = axum::http::HeaderValue::from_str(&stream_res.selected_provider) {
            resp.headers_mut().insert("x-orbit-provider", val);
        }
        let mode_str = match stream_res.execution_mode {
            ExecutionMode::Live => "live",
            ExecutionMode::RecordedReplay => "recorded_replay",
            ExecutionMode::HybridFork => "hybrid_fork",
        };
        if let Ok(val) = axum::http::HeaderValue::from_str(mode_str) {
            resp.headers_mut().insert("x-orbit-execution-mode", val);
        }
        if stream_res.steered {
            resp.headers_mut().insert(
                "x-orbit-steered",
                axum::http::HeaderValue::from_static("true"),
            );
        }
        if let Some(ref stage) = stream_res.compaction_stage {
            if let Ok(val) = axum::http::HeaderValue::from_str(stage) {
                resp.headers_mut().insert("x-orbit-compacted", val);
            }
            if let Ok(val) =
                axum::http::HeaderValue::from_str(&stream_res.compaction_tokens_saved.to_string())
            {
                resp.headers_mut()
                    .insert("x-orbit-compaction-tokens-saved", val);
            }
        }
        if stream_res.sticky_provider_used {
            resp.headers_mut().insert(
                "x-orbit-sticky-provider",
                axum::http::HeaderValue::from_static("true"),
            );
        }
        if stream_res.pii_redacted_count > 0 {
            if let Ok(val) =
                axum::http::HeaderValue::from_str(&stream_res.pii_redacted_count.to_string())
            {
                resp.headers_mut().insert("x-orbit-pii-redacted", val);
            }
        }
        return Ok(resp);
    }

    let proxy_res = match gw
        .chat_completions_with_project(
            LlmProxyRequest {
                task_id,
                attempt_epoch,
                step_key,
                priority,
                body,
            },
            project_ctx,
        )
        .await
    {
        Ok(res) => {
            if res.replayed {
                refund_on_replay(
                    &state,
                    &principal.tenant_id,
                    resolved_project.as_ref(),
                    &mut credit_debit,
                    call_cost,
                )
                .await;
            }
            let outcome = if res.replayed {
                "replayed"
            } else if res.failover_attempts > 0 {
                "failover_recovered"
            } else {
                "succeeded"
            };
            let est_cost = res.cost_nano_usd.as_u64() as i64;
            let saved = if res.cache_hit || res.replayed {
                est_cost
            } else if res.failover_attempts > 0 {
                500_000
            } else {
                0
            };
            let _ = state
                .store
                .record_gateway_usage_event(orbit_state::RecordGatewayUsageEventParams {
                    id: format!("gwu_{}", Uuid::new_v4().simple()),
                    tenant_id: principal.tenant_id.clone(),
                    project_id: resolved_project.as_ref().map(|p| p.project_id.clone()),
                    api_key_id: api_key_id_opt.map(|u| u.to_string()),
                    provider_key_id: res.key_id_used.clone(),
                    provider_key_name: res.key_name_used.clone(),
                    provider: res
                        .provider_used
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string()),
                    model: res.selected_model.clone(),
                    status_code: 200,
                    outcome: outcome.to_string(),
                    failover_attempts: res.failover_attempts as i32,
                    input_tokens: res.input_tokens as i64,
                    output_tokens: res.output_tokens as i64,
                    cached_tokens: res.cached_prompt_tokens as i64,
                    tokens_exact: res.tokens_exact,
                    estimated_provider_cost_nano_usd: if res.replayed { 0 } else { est_cost },
                    orbit_fee_nano_usd: if res.replayed { 0 } else { call_cost },
                    saved_nano_usd: saved,
                    latency_ms: res.latency_ms as i64,
                    task_id: Some(task_id.as_uuid().to_string()),
                    attempt_epoch: Some(attempt_epoch.as_u64() as i64),
                    error_code: None,
                    created_at: state.ops.clock.now(),
                })
                .await;
            res
        }
        Err(e) => {
            let api_err = ApiError::from_gateway(e, rid);
            let st_code = i32::from(api_err.status.as_u16());
            let is_fail_fast = refund_on_fail_fast(
                &state,
                &principal.tenant_id,
                &credit_debit,
                api_err.status.as_u16(),
            )
            .await;
            let outcome = if st_code == 429 {
                "rate_limited"
            } else if st_code == 402 {
                "blocked_budget"
            } else if is_fail_fast {
                "blocked_config"
            } else {
                "upstream_error"
            };
            let _ = state
                .store
                .record_gateway_usage_event(orbit_state::RecordGatewayUsageEventParams {
                    id: format!("gwu_{}", Uuid::new_v4().simple()),
                    tenant_id: principal.tenant_id.clone(),
                    project_id: resolved_project.as_ref().map(|p| p.project_id.clone()),
                    api_key_id: api_key_id_opt.map(|u| u.to_string()),
                    provider_key_id: None,
                    provider_key_name: None,
                    provider: "unknown".to_string(),
                    model: req_model_label,
                    status_code: st_code,
                    outcome: outcome.to_string(),
                    failover_attempts: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_tokens: 0,
                    tokens_exact: false,
                    estimated_provider_cost_nano_usd: 0,
                    orbit_fee_nano_usd: if is_fail_fast { 0 } else { call_cost },
                    saved_nano_usd: 0,
                    latency_ms: 0,
                    task_id: Some(task_id.as_uuid().to_string()),
                    attempt_epoch: Some(attempt_epoch.as_u64() as i64),
                    error_code: Some(api_err.body.code.clone()),
                    created_at: state.ops.clock.now(),
                })
                .await;
            dropin_guard.fail(api_err.body.code.clone()).await;
            return Err(api_err);
        }
    };

    dropin_guard.complete().await;
    let mut resp = Json(proxy_res.body).into_response();
    if let Some(ref proj) = resolved_project {
        if let Ok(val) = axum::http::HeaderValue::from_str(&proj.slug) {
            resp.headers_mut().insert("x-orbit-project", val);
        }
    }
    if let Some(ref prov) = proxy_res.provider_used {
        if let Ok(val) = axum::http::HeaderValue::from_str(prov) {
            resp.headers_mut().insert("x-orbit-provider-used", val);
        }
    }
    if let Some(ref key_name) = proxy_res.key_name_used {
        if let Ok(val) = axum::http::HeaderValue::from_str(key_name) {
            resp.headers_mut().insert("x-orbit-key-name", val.clone());
            resp.headers_mut().insert("x-orbit-selected-key-name", val);
        }
    }
    if let Ok(val) = axum::http::HeaderValue::from_str(&proxy_res.failover_attempts.to_string()) {
        resp.headers_mut().insert("x-orbit-failover-attempts", val);
    }
    let rem_usd = (credit_debit.account.balance_nano_usd as f64) / 1_000_000_000.0;
    if let Ok(val) = axum::http::HeaderValue::from_str(&format!("{rem_usd:.6}")) {
        resp.headers_mut()
            .insert("x-orbit-budget-remaining-usd", val);
    }
    if let Ok(val) =
        axum::http::HeaderValue::from_str(if proxy_res.replayed { "true" } else { "false" })
    {
        resp.headers_mut().insert("x-orbit-replayed", val);
    }
    if let Ok(val) =
        axum::http::HeaderValue::from_str(if proxy_res.cache_hit { "true" } else { "false" })
    {
        resp.headers_mut().insert("x-orbit-cache-hit", val);
    }
    if let Ok(val) = axum::http::HeaderValue::from_str(if proxy_res.fallback_used {
        "true"
    } else {
        "false"
    }) {
        resp.headers_mut().insert("x-orbit-fallback-used", val);
    }
    if let Ok(val) = axum::http::HeaderValue::from_str(&proxy_res.selected_model) {
        resp.headers_mut().insert("x-orbit-selected-model", val);
    }
    if proxy_res.budget_downgraded {
        resp.headers_mut().insert(
            "x-orbit-budget-downgraded",
            axum::http::HeaderValue::from_static("true"),
        );
        if let Ok(val) = axum::http::HeaderValue::from_str(&proxy_res.selected_model) {
            resp.headers_mut().insert("x-orbit-routed-model", val);
        }
    }
    stamp_handoff_headers(
        &mut resp,
        proxy_res.run_id.as_deref(),
        &proxy_res.context_applied,
        &proxy_res.context_taint,
    );
    let mode_str = match proxy_res.execution_mode {
        ExecutionMode::Live => "live",
        ExecutionMode::RecordedReplay => "recorded_replay",
        ExecutionMode::HybridFork => "hybrid_fork",
    };
    if let Ok(val) = axum::http::HeaderValue::from_str(mode_str) {
        resp.headers_mut().insert("x-orbit-execution-mode", val);
    }
    if proxy_res.steered {
        resp.headers_mut().insert(
            "x-orbit-steered",
            axum::http::HeaderValue::from_static("true"),
        );
    }
    if let Some(tier) = proxy_res.healing_tier {
        if let Ok(val) = axum::http::HeaderValue::from_str(&tier.to_string()) {
            resp.headers_mut().insert("x-orbit-healing-tier", val);
        }
    }
    if let Some(ref stage) = proxy_res.compaction_stage {
        if let Ok(val) = axum::http::HeaderValue::from_str(stage) {
            resp.headers_mut().insert("x-orbit-compacted", val);
        }
        if let Ok(val) =
            axum::http::HeaderValue::from_str(&proxy_res.compaction_tokens_saved.to_string())
        {
            resp.headers_mut()
                .insert("x-orbit-compaction-tokens-saved", val);
        }
    }
    if proxy_res.cached_prompt_tokens > 0 {
        if let Ok(val) =
            axum::http::HeaderValue::from_str(&proxy_res.cached_prompt_tokens.to_string())
        {
            resp.headers_mut().insert("x-orbit-cache-read-tokens", val);
        }
    }
    if proxy_res.sticky_provider_used {
        resp.headers_mut().insert(
            "x-orbit-sticky-provider",
            axum::http::HeaderValue::from_static("true"),
        );
    }
    if proxy_res.pii_redacted_count > 0 {
        if let Ok(val) =
            axum::http::HeaderValue::from_str(&proxy_res.pii_redacted_count.to_string())
        {
            resp.headers_mut().insert("x-orbit-pii-redacted", val);
        }
    }
    Ok(apply_credit_headers_to_response(resp, &credit_debit))
}

/// `POST /v1/responses` — OpenAI Responses API translator routed through `LlmGateway`.
pub async fn llm_responses(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let _ = enforce_runtime_license(&state, rid).await?;
    let resolved_project =
        resolve_gateway_project(&state, &principal, &headers, &body, rid).await?;
    let role_header = extract_role_header(&headers);
    let context_from = extract_context_from_header(&headers, rid)?;
    let ephemeral_keys = extract_ephemeral_keys(&headers, rid)?;
    let locked_project_id_ctx = if principal.auth_method != orbit_core::AuthMethod::Local {
        principal
            .project_id
            .as_ref()
            .map(|p| p.as_str().to_string())
    } else {
        None
    };
    let call_cost = state
        .ops
        .credit_pricing_snapshot()
        .cost_for(orbit_core::MeteredOperation::GatewayCall);
    if let Some(ref proj) = resolved_project {
        let now = state.ops.clock.now();
        if let Err(e) = state
            .store
            .reserve_project_daily_budget(&principal.tenant_id, &proj.project_id, call_cost, now)
            .await
        {
            let api_err = ApiError::from_state(e, rid);
            let req_model_early = body
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            record_project_fail_fast_event(
                &state,
                &principal,
                Some(proj.project_id.clone()),
                req_model_early,
                i32::from(api_err.status.as_u16()),
                &api_err.body.code,
                if api_err.status == StatusCode::PAYMENT_REQUIRED {
                    "blocked_budget"
                } else {
                    "blocked_config"
                },
            )
            .await;
            return Err(api_err);
        }
    }
    let mut credit_debit = match enforce_and_debit_credits(
        &state,
        &principal.tenant_id,
        orbit_core::MeteredOperation::GatewayCall,
        "POST /v1/responses",
        rid,
    )
    .await
    {
        Ok(debit) => debit,
        Err(api_err) => {
            let req_model_early = body
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            record_project_fail_fast_event(
                &state,
                &principal,
                resolved_project.as_ref().map(|p| p.project_id.clone()),
                req_model_early,
                i32::from(api_err.status.as_u16()),
                &api_err.body.code,
                if api_err.status == StatusCode::PAYMENT_REQUIRED {
                    "blocked_budget"
                } else {
                    "blocked_config"
                },
            )
            .await;
            return Err(api_err);
        }
    };
    let Some(gw) = state.gateway.as_ref() else {
        let api_err = ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        );
        let _ = refund_on_fail_fast(
            &state,
            &principal.tenant_id,
            &credit_debit,
            api_err.status.as_u16(),
        )
        .await;
        return Err(api_err);
    };

    let (task_id, attempt_epoch, is_dropin) =
        resolve_task_or_dropin_context(&state, &principal, &headers, rid).await?;
    let dropin_guard = DropinTaskGuard::new(state.clone(), task_id, attempt_epoch, is_dropin);
    let step_key = headers
        .get("x-orbit-step-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| body.get("step_key").and_then(|v| v.as_str()))
        .map(StepKey::new)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let priority = headers
        .get("x-orbit-priority")
        .and_then(|v| v.to_str().ok())
        .map(priority_from_str)
        .unwrap_or(TaskPriority::Normal);

    let mut chat_body = orbit_core::responses_request_to_chat_body(&body)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let raw_requested_model = chat_body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    apply_project_default_model(
        &mut chat_body,
        resolved_project.as_ref(),
        role_header.as_deref(),
    );
    let wants_stream = chat_body.get("stream").and_then(|v| v.as_bool()) == Some(true);
    let response_id = format!("resp_{}", Uuid::new_v4().simple());
    let project_ctx = if is_dropin
        || resolved_project.is_some()
        || role_header.is_some()
        || !context_from.is_empty()
        || ephemeral_keys.is_some()
    {
        Some(orbit_gateway::ProjectDispatchContext {
            project_id: resolved_project.as_ref().map(|p| p.project_id.clone()),
            pinned_provider_key_ids: resolved_project
                .as_ref()
                .and_then(|p| p.pinned_provider_key_ids.clone()),
            project: resolved_project.clone(),
            role_header: role_header.clone(),
            context_from: context_from.clone(),
            locked_project_id: locked_project_id_ctx.clone(),
            is_dropin_carrier: is_dropin,
            ephemeral_keys,
            raw_requested_model,
        })
    } else {
        None
    };

    if wants_stream {
        let stream_res = match gw
            .chat_completions_stream_with_project(
                LlmProxyRequest {
                    task_id,
                    attempt_epoch,
                    step_key,
                    priority,
                    body: chat_body,
                },
                project_ctx.clone(),
            )
            .await
        {
            Ok(res) => res,
            Err(e) => {
                let api_err = ApiError::from_gateway(e, rid);
                let is_ff = refund_on_fail_fast(
                    &state,
                    &principal.tenant_id,
                    &credit_debit,
                    api_err.status.as_u16(),
                )
                .await;
                record_project_fail_fast_event(
                    &state,
                    &principal,
                    resolved_project.as_ref().map(|p| p.project_id.clone()),
                    body.get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown"),
                    i32::from(api_err.status.as_u16()),
                    &api_err.body.code,
                    if is_ff {
                        "blocked_config"
                    } else {
                        "upstream_error"
                    },
                )
                .await;
                dropin_guard.fail(api_err.body.code.clone()).await;
                return Err(api_err);
            }
        };

        let mut upstream_rx = stream_res.rx;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<axum::body::Bytes, std::io::Error>>(32);
        let resp_id_c = response_id.clone();
        tokio::spawn(async move {
            let mut buf = String::new();
            let mut seq: u64 = 0;
            let mut failed_reason: Option<String> = None;
            while let Some(item) = upstream_rx.recv().await {
                match item {
                    Ok(bytes) => {
                        if buf.len().saturating_add(bytes.len())
                            > orbit_gateway::MAX_SSE_FRAME_BYTES
                        {
                            buf.clear();
                            failed_reason =
                                Some("upstream SSE frame exceeded 4 MiB safety cap".to_string());
                            break;
                        }
                        let mut scan_offset = buf.len().saturating_sub(1);
                        buf.push_str(&String::from_utf8_lossy(&bytes));
                        while let Some(rel_idx) = buf[scan_offset..].find("\n\n") {
                            let idx = scan_offset + rel_idx;
                            let frame = buf[..idx].to_string();
                            buf.drain(..idx + 2);
                            scan_offset = 0;
                            for line in frame.lines() {
                                let trimmed = line.trim();
                                let Some(data_str) = trimmed.strip_prefix("data:") else {
                                    continue;
                                };
                                let payload_str = data_str.trim();
                                if payload_str == "[DONE]" {
                                    continue;
                                }
                                if let Ok(chunk) =
                                    serde_json::from_str::<serde_json::Value>(payload_str)
                                {
                                    for (ev_name, ev_json) in
                                        orbit_core::chat_sse_chunk_to_responses_sse_frames(
                                            &chunk, &resp_id_c, &mut seq,
                                        )
                                    {
                                        let sse = format!("event: {ev_name}\ndata: {ev_json}\n\n");
                                        if tx.send(Ok(axum::body::Bytes::from(sse))).await.is_err()
                                        {
                                            dropin_guard.fail("dropin_client_disconnected").await;
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        failed_reason = Some(format!("dropin_stream_error: {err}"));
                        let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                        break;
                    }
                }
            }
            if let Some(reason) = failed_reason {
                dropin_guard.fail(reason).await;
            } else {
                dropin_guard.complete().await;
            }
        });

        let byte_stream = tokio_stream::wrappers::ReceiverStream::new(rx);
        let mut resp = Response::new(axum::body::Body::from_stream(byte_stream));
        *resp.status_mut() = StatusCode::OK;
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/event-stream; charset=utf-8"),
        );
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        );
        if let Some(ref proj) = resolved_project {
            if let Ok(val) = axum::http::HeaderValue::from_str(&proj.slug) {
                resp.headers_mut().insert("x-orbit-project", val);
            }
        }
        if let Ok(val) = axum::http::HeaderValue::from_str(&stream_res.selected_model) {
            resp.headers_mut().insert("x-orbit-selected-model", val);
        }
        if stream_res.budget_downgraded {
            resp.headers_mut().insert(
                "x-orbit-budget-downgraded",
                axum::http::HeaderValue::from_static("true"),
            );
            if let Ok(val) = axum::http::HeaderValue::from_str(&stream_res.selected_model) {
                resp.headers_mut().insert("x-orbit-routed-model", val);
            }
        }
        if let Some(ref key_name) = stream_res.key_name_used {
            if let Ok(val) = axum::http::HeaderValue::from_str(key_name) {
                resp.headers_mut().insert("x-orbit-selected-key-name", val);
            }
        }
        if let Ok(val) = axum::http::HeaderValue::from_str(&stream_res.selected_provider) {
            resp.headers_mut().insert("x-orbit-provider", val);
        }
        if let Ok(val) =
            axum::http::HeaderValue::from_str(if stream_res.replayed { "true" } else { "false" })
        {
            resp.headers_mut().insert("x-orbit-replayed", val);
        }
        if stream_res.replayed {
            refund_on_replay(
                &state,
                &principal.tenant_id,
                resolved_project.as_ref(),
                &mut credit_debit,
                call_cost,
            )
            .await;
        }
        stamp_handoff_headers(
            &mut resp,
            stream_res.run_id.as_deref(),
            &stream_res.context_applied,
            &stream_res.context_taint,
        );
        return Ok(resp);
    }

    let proxy_res = match gw
        .chat_completions_with_project(
            LlmProxyRequest {
                task_id,
                attempt_epoch,
                step_key,
                priority,
                body: chat_body,
            },
            project_ctx,
        )
        .await
    {
        Ok(res) => res,
        Err(e) => {
            let api_err = ApiError::from_gateway(e, rid);
            let is_ff = refund_on_fail_fast(
                &state,
                &principal.tenant_id,
                &credit_debit,
                api_err.status.as_u16(),
            )
            .await;
            record_project_fail_fast_event(
                &state,
                &principal,
                resolved_project.as_ref().map(|p| p.project_id.clone()),
                body.get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown"),
                i32::from(api_err.status.as_u16()),
                &api_err.body.code,
                if api_err.status == StatusCode::PAYMENT_REQUIRED {
                    "blocked_budget"
                } else if is_ff {
                    "blocked_config"
                } else {
                    "upstream_error"
                },
            )
            .await;
            dropin_guard.fail(api_err.body.code.clone()).await;
            return Err(api_err);
        }
    };

    dropin_guard.complete().await;
    if proxy_res.replayed {
        refund_on_replay(
            &state,
            &principal.tenant_id,
            resolved_project.as_ref(),
            &mut credit_debit,
            call_cost,
        )
        .await;
    }
    let responses_body = orbit_core::chat_response_to_responses_body(
        &proxy_res.body,
        &response_id,
        OffsetDateTime::now_utc().unix_timestamp(),
    );
    let mut resp = Json(responses_body).into_response();
    if let Some(ref proj) = resolved_project {
        if let Ok(val) = axum::http::HeaderValue::from_str(&proj.slug) {
            resp.headers_mut().insert("x-orbit-project", val);
        }
    }
    if let Some(ref key_name) = proxy_res.key_name_used {
        if let Ok(val) = axum::http::HeaderValue::from_str(key_name) {
            resp.headers_mut().insert("x-orbit-key-name", val.clone());
            resp.headers_mut().insert("x-orbit-selected-key-name", val);
        }
    }
    if let Ok(val) =
        axum::http::HeaderValue::from_str(if proxy_res.replayed { "true" } else { "false" })
    {
        resp.headers_mut().insert("x-orbit-replayed", val);
    }
    if let Ok(val) = axum::http::HeaderValue::from_str(&proxy_res.selected_model) {
        resp.headers_mut().insert("x-orbit-selected-model", val);
    }
    if proxy_res.budget_downgraded {
        resp.headers_mut().insert(
            "x-orbit-budget-downgraded",
            axum::http::HeaderValue::from_static("true"),
        );
        if let Ok(val) = axum::http::HeaderValue::from_str(&proxy_res.selected_model) {
            resp.headers_mut().insert("x-orbit-routed-model", val);
        }
    }
    stamp_handoff_headers(
        &mut resp,
        proxy_res.run_id.as_deref(),
        &proxy_res.context_applied,
        &proxy_res.context_taint,
    );
    if proxy_res.pii_redacted_count > 0 {
        if let Ok(val) =
            axum::http::HeaderValue::from_str(&proxy_res.pii_redacted_count.to_string())
        {
            resp.headers_mut().insert("x-orbit-pii-redacted", val);
        }
    }
    Ok(apply_credit_headers_to_response(resp, &credit_debit))
}

/// `POST /v1/messages` (and alias `POST /v1/llm/messages`) — Inbound Anthropic Messages API
/// translator routed through ORBIT's unified `llm_chat_completions` pipeline so auth, project
/// scoping, key pinning, `X-Orbit-Role`, credit debit/fail-fast refund, `X-Orbit-Step-Key`
/// replay, and `x-orbit-*` headers stay 100% identical.
pub async fn llm_anthropic_messages(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let requested_model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let wants_stream = body.get("stream").and_then(|v| v.as_bool()) == Some(true);
    let openai_body = orbit_gateway::anthropic::anthropic_to_openai_request(&body);

    let resp = llm_chat_completions(
        State(state),
        Extension(principal),
        headers,
        Json(openai_body),
    )
    .await?;

    if wants_stream {
        return Ok(resp);
    }

    let (parts, resp_body) = resp.into_parts();
    let bytes = axum::body::to_bytes(resp_body, 16 * 1024 * 1024)
        .await
        .map_err(|e| ApiError {
            status: StatusCode::BAD_GATEWAY,
            body: orbit_protocol::ApiErrorResponse {
                code: "INTERNAL_ERROR".to_string(),
                message: format!("failed to read translated gateway response: {e}"),
                retryable: false,
                request_id: None,
                details: None,
            },
        })?;
    let openai_json: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), None))?;
    let anthropic_json =
        orbit_gateway::anthropic::openai_to_anthropic_response(&openai_json, &requested_model);

    let mut out = Json(anthropic_json).into_response();
    *out.status_mut() = parts.status;
    for (k, v) in parts.headers.iter() {
        if k != header::CONTENT_LENGTH && k != header::CONTENT_TYPE {
            out.headers_mut().insert(k.clone(), v.clone());
        }
    }
    Ok(out)
}

/// `POST /v1/embeddings` — Governed OpenAI-compatible embeddings pass-through.
pub async fn llm_embeddings(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let _ = enforce_runtime_license(&state, rid).await?;
    let resolved_project =
        resolve_gateway_project(&state, &principal, &headers, &body, rid).await?;
    let locked_project_id_ctx = if principal.auth_method != orbit_core::AuthMethod::Local {
        principal
            .project_id
            .as_ref()
            .map(|p| p.as_str().to_string())
    } else {
        None
    };
    let ephemeral_keys = extract_ephemeral_keys(&headers, rid)?;
    let raw_requested_model = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let credit_debit = enforce_and_debit_credits(
        &state,
        &principal.tenant_id,
        orbit_core::MeteredOperation::GatewayCall,
        "POST /v1/embeddings",
        rid,
    )
    .await?;
    let Some(gw) = state.gateway.as_ref() else {
        let api_err = ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        );
        let _ = refund_on_fail_fast(
            &state,
            &principal.tenant_id,
            &credit_debit,
            api_err.status.as_u16(),
        )
        .await;
        return Err(api_err);
    };

    let (task_id, attempt_epoch, is_dropin) =
        resolve_task_or_dropin_context(&state, &principal, &headers, rid).await?;
    let dropin_guard = DropinTaskGuard::new(state.clone(), task_id, attempt_epoch, is_dropin);
    let step_key = headers
        .get("x-orbit-step-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| body.get("step_key").and_then(|v| v.as_str()))
        .map(StepKey::new)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let priority = headers
        .get("x-orbit-priority")
        .and_then(|v| v.to_str().ok())
        .map(priority_from_str)
        .unwrap_or(TaskPriority::Normal);

    let emb_project_ctx = if ephemeral_keys.is_some() || resolved_project.is_some() {
        Some(orbit_gateway::ProjectDispatchContext {
            project_id: resolved_project.as_ref().map(|p| p.project_id.clone()),
            pinned_provider_key_ids: resolved_project
                .as_ref()
                .and_then(|p| p.pinned_provider_key_ids.clone()),
            project: resolved_project,
            locked_project_id: locked_project_id_ctx,
            is_dropin_carrier: is_dropin,
            ephemeral_keys,
            raw_requested_model,
            ..Default::default()
        })
    } else {
        None
    };
    let proxy_res = match gw
        .embeddings_with_project(
            LlmProxyRequest {
                task_id,
                attempt_epoch,
                step_key,
                priority,
                body,
            },
            emb_project_ctx,
        )
        .await
    {
        Ok(res) => res,
        Err(e) => {
            let api_err = ApiError::from_gateway(e, rid);
            let _ = refund_on_fail_fast(
                &state,
                &principal.tenant_id,
                &credit_debit,
                api_err.status.as_u16(),
            )
            .await;
            dropin_guard.fail(api_err.body.code.clone()).await;
            return Err(api_err);
        }
    };

    dropin_guard.complete().await;
    let mut resp = Json(proxy_res.body).into_response();
    if let Some(ref key_name) = proxy_res.key_name_used {
        if let Ok(val) = axum::http::HeaderValue::from_str(key_name) {
            resp.headers_mut().insert("x-orbit-selected-key-name", val);
        }
    }
    if let Ok(val) =
        axum::http::HeaderValue::from_str(if proxy_res.replayed { "true" } else { "false" })
    {
        resp.headers_mut().insert("x-orbit-replayed", val);
    }
    if proxy_res.pii_redacted_count > 0 {
        if let Ok(val) =
            axum::http::HeaderValue::from_str(&proxy_res.pii_redacted_count.to_string())
        {
            resp.headers_mut().insert("x-orbit-pii-redacted", val);
        }
    }
    Ok(apply_credit_headers_to_response(resp, &credit_debit))
}

pub(super) fn tool_to_dto(spec: ToolSpec) -> ToolResponse {
    let input_schema =
        serde_json::from_str(&spec.input_schema_json).unwrap_or_else(|_| serde_json::json!({}));
    ToolResponse {
        tool_id: spec.tool_id,
        name: spec.name,
        kind: spec.kind,
        description: spec.description,
        input_schema,
        pinned_definition_digest: spec.pinned_definition_digest,
        trust_level: spec.trust_level,
        side_effect_class: spec.side_effect_class,
        default_replay_policy: spec.default_replay_policy,
        endpoint_url: spec.endpoint_url,
        root_dir: spec.root_dir,
        quarantined: spec.quarantined,
        timeout_ms: spec.timeout_ms,
        sandbox_policy: spec.sandbox_policy,
        wasm_artifact_ref: spec.wasm_artifact_ref,
        created_at: spec.created_at,
    }
}

pub(super) fn decode_base64_bytes(input: &str) -> Result<Vec<u8>, StateError> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err(StateError::Core(CoreError::InvalidIdentifier {
            reason: "invalid base64 length".to_string(),
        }));
    }
    let val = |b: u8| -> Result<u8, StateError> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid base64 character '{}'", b as char),
            })),
        }
    };
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    let (chunks, _) = cleaned.as_chunks::<4>();
    for chunk in chunks {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

/// `POST /v1/tools`
pub async fn register_tool(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RegisterToolRequest>,
) -> Result<(StatusCode, Json<ToolResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTool)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = OffsetDateTime::now_utc();
    let pinned_digest = match req.pinned_definition_digest {
        Some(d) => d,
        None => compute_tool_definition_digest(&req.name, &req.description, &req.input_schema)
            .map_err(|e| ApiError::from_state(e, rid))?,
    };
    let input_schema_json = serde_json::to_string(&req.input_schema)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
    let wasm_artifact_ref = if let Some(b64) = req.wasm_bytes_base64.as_deref() {
        let bytes = decode_base64_bytes(b64).map_err(|e| ApiError::from_state(e, rid))?;
        let pref = state
            .artifacts
            .put_bytes(&bytes)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        Some(pref)
    } else {
        None
    };
    let sandbox_policy = req.sandbox_policy.or_else(|| {
        if req.kind == orbit_core::ToolKind::Wasm {
            Some(orbit_core::SandboxPolicy::default_wasm())
        } else {
            None
        }
    });
    let desc_scan = orbit_core::scan_tool_definition_for_poisoning(
        &req.name,
        &req.description,
        &req.input_schema,
    );
    let spec = ToolSpec {
        tool_id: req
            .tool_id
            .unwrap_or_else(|| ToolId::from_uuid(Uuid::new_v4())),
        name: req.name,
        kind: req.kind,
        description: req.description,
        input_schema_json,
        pinned_definition_digest: pinned_digest,
        trust_level: req.trust_level,
        side_effect_class: req.side_effect_class,
        default_replay_policy: req.default_replay_policy,
        endpoint_url: req.endpoint_url,
        root_dir: req.root_dir,
        quarantined: desc_scan.poisoned,
        timeout_ms: req.timeout_ms,
        sandbox_policy,
        wasm_artifact_ref,
        created_at: now,
    };

    state
        .store
        .register_tool(&spec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .set_tool_tenant(spec.tool_id, &principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok((StatusCode::CREATED, Json(tool_to_dto(spec))))
}

/// `POST /v1/tasks/{task_id}/provenance/declassify` (P2.1 CaMeL explicit sink declassification).
pub async fn declassify_provenance(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    Json(req): Json<orbit_protocol::DeclassifyProvenanceRequest>,
) -> Result<Json<orbit_protocol::DeclassifyProvenanceResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(task_id);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTool)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(owner) = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        authorize_action(&principal, &owner, AuthAction::ManageTool)
            .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }
    let declassified = state
        .store
        .declassify_value_provenance(
            &principal.tenant_id,
            tid,
            &req.value_ref,
            &req.sink_tool_name,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if declassified {
        if let Ok(Some(task)) = state.store.get_task(tid).await {
            let _ = state
                .store
                .record_event(orbit_state::RecordEventParams {
                    ts: OffsetDateTime::now_utc(),
                    workflow_id: task.record.workflow_id,
                    task_id: Some(tid),
                    attempt_epoch: Some(task.record.attempt_epoch),
                    execution_mode: ExecutionMode::Live,
                    kind: orbit_core::EventKind::ProvenanceDeclassified,
                    detail: serde_json::json!({
                        "value_ref": req.value_ref,
                        "sink_tool_name": req.sink_tool_name,
                        "reason": req.reason,
                    }),
                })
                .await;
        }
    }
    Ok(Json(orbit_protocol::DeclassifyProvenanceResponse {
        task_id: tid,
        value_ref: req.value_ref,
        sink_tool_name: req.sink_tool_name,
        declassified,
    }))
}

/// `GET /v1/tools`
pub async fn list_tools(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<ListToolsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let tools = state
        .store
        .list_tools_for_tenant(&principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListToolsResponse {
        tools: tools.into_iter().map(tool_to_dto).collect(),
    }))
}

/// `POST /v1/tools/{tool_id}/approve-pin`
pub async fn approve_tool_pin(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(tool_id): Path<Uuid>,
    Json(req): Json<ApproveToolPinRequest>,
) -> Result<Json<ToolResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = ToolId::from_uuid(tool_id);
    require_tool_access(&state, &principal, tid, AuthAction::ManageTool, rid).await?;
    let now = OffsetDateTime::now_utc();
    let updated = state
        .store
        .approve_tool_pin(tid, &req.pinned_definition_digest, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(tool_to_dto(updated)))
}

/// `POST /v1/tools/invoke`
pub async fn invoke_tool(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(mut req): Json<InvokeToolRequest>,
) -> Result<(HeaderMap, Json<InvokeToolResponse>), ApiError> {
    if req.release_token.is_none() {
        if let Some(tok) = headers
            .get("x-orbit-release-token")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req.release_token = Some(tok.to_string());
        }
    }
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let _ = enforce_runtime_license(&state, rid).await?;
    let credit_debit = enforce_and_debit_credits(
        &state,
        &principal.tenant_id,
        orbit_core::MeteredOperation::SecurityCheck,
        "POST /v1/tools/invoke",
        rid,
    )
    .await?;
    let tgw = state.tool_gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("Tool gateway is not configured".into()),
            rid,
        )
    })?;

    let task_id = extract_task_header(&headers, rid)?;
    require_task_access(
        &state,
        &principal,
        task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let attempt_epoch = extract_epoch_header(&headers, rid)?;

    let resp = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch,
            req,
        })
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;

    let mut resp_headers = HeaderMap::new();
    apply_credit_headers_to_map(&mut resp_headers, &credit_debit);
    Ok((resp_headers, Json(resp)))
}

/// `GET /v1/artifacts/{digest}/slice`
pub async fn get_artifact_slice(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(digest_str): Path<String>,
    Query(query): Query<ArtifactSliceQuery>,
) -> Result<Json<ArtifactSliceResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let digest = ContentDigest::new(digest_str)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let pref = orbit_core::PayloadRef::Blob {
        digest: digest.clone(),
        media_type: "application/octet-stream".to_string(),
        byte_len: 0,
    };
    let bytes = state
        .artifacts
        .get_bytes(&pref)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let total_bytes = bytes.len() as u64;
    let offset = query.offset.unwrap_or(0).min(total_bytes);
    let limit = query.limit.unwrap_or(4096).min(1_048_576);
    let start = offset as usize;
    let end = (offset.saturating_add(limit)).min(total_bytes) as usize;
    let slice = &bytes[start..end];
    let content = String::from_utf8_lossy(slice).into_owned();
    let eof = (end as u64) >= total_bytes;

    Ok(Json(ArtifactSliceResponse {
        digest,
        offset,
        limit,
        total_bytes,
        content,
        eof,
    }))
}

pub(super) fn model_to_dto(m: StoredModel) -> ModelResponse {
    ModelResponse {
        model_id: m.spec.model_id,
        provider: m.spec.provider,
        display_name: m.spec.display_name,
        capabilities: m.spec.capabilities,
        context_window_tokens: m.spec.context_window_tokens,
        cost_tier: m.spec.cost_tier,
        input_nano_usd_per_token: m.spec.input_nano_usd_per_token,
        output_nano_usd_per_token: m.spec.output_nano_usd_per_token,
        expected_latency_ms: m.spec.expected_latency_ms,
        health: m.spec.health,
        enabled: m.spec.enabled,
        upstream_model_id: m.spec.upstream_model_id,
        updated_at: m.updated_at,
    }
}

/// `POST /v1/models` — Register or update a model in the catalog.
pub async fn register_model(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RegisterModelRequest>,
) -> Result<(StatusCode, Json<ModelResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageTool)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let spec = ModelSpec {
        model_id: req.model_id,
        provider: req.provider,
        display_name: req.display_name,
        capabilities: req.capabilities,
        context_window_tokens: req.context_window_tokens,
        cost_tier: req.cost_tier,
        input_nano_usd_per_token: req.input_nano_usd_per_token,
        output_nano_usd_per_token: req.output_nano_usd_per_token,
        expected_latency_ms: req.expected_latency_ms,
        health: req.health,
        enabled: req.enabled,
        upstream_model_id: req.upstream_model_id,
    };
    let stored = state
        .store
        .register_model(&spec, OffsetDateTime::now_utc())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok((StatusCode::CREATED, Json(model_to_dto(stored))))
}

/// `GET /v1/models` — List registered models in the catalog.
pub async fn list_models(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::ListModelsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let models = state
        .store
        .list_models()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(orbit_protocol::ListModelsResponse {
        models: models.into_iter().map(model_to_dto).collect(),
    }))
}

pub(super) fn provider_to_dto(
    spec: orbit_core::ProviderSpec,
    gateway: Option<&Arc<orbit_gateway::LlmGateway<dyn orbit_state::StateStore>>>,
    now: OffsetDateTime,
) -> orbit_protocol::ProviderResponse {
    let configured = gateway.is_some_and(|gw| gw.vault().is_provider_configured(&spec));
    let health = gateway.map(|gw| {
        let snap = gw
            .health_registry()
            .snapshot_provider(&spec.provider_id, now);
        orbit_protocol::ProviderHealthDto {
            circuit_state: snap.circuit_state,
            ewma_latency_ms: snap.ewma_latency_ms,
            ewma_ttft_ms: snap.ewma_ttft_ms,
            ewma_tpot_ms: snap.ewma_tpot_ms,
            error_rate: snap.error_rate,
            in_flight: snap.in_flight,
            cooldown_remaining_secs: snap.cooldown_remaining_secs,
            remaining_requests: snap.remaining_requests,
            remaining_tokens: snap.remaining_tokens,
            total_requests: snap.total_requests,
            total_failures: snap.total_failures,
            total_rate_limits: snap.total_rate_limits,
            peak_ewma_score: snap.peak_ewma_score,
        }
    });
    orbit_protocol::ProviderResponse {
        provider_id: spec.provider_id,
        display_name: spec.display_name,
        protocol: spec.protocol,
        base_url: spec.base_url,
        env_api_key_names: spec.env_api_key_names,
        auth_scheme: spec.auth_scheme,
        default_headers: spec.default_headers,
        quirks: spec.quirks,
        default_rpm: spec.default_rpm,
        default_tpm: spec.default_tpm,
        enabled: spec.enabled,
        builtin: spec.builtin,
        configured,
        health,
    }
}

/// `GET /v1/providers` — List built-in and custom LLM providers (without raw API keys).
pub async fn list_providers(
    State(state): State<AppState>,
    Extension(principal): Extension<orbit_core::AuthPrincipal>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::ListProvidersResponse>, ApiError> {
    let rid = req_id(&headers);
    orbit_core::authorize_action(
        &principal,
        &principal.tenant_id,
        orbit_core::AuthAction::ReadState,
    )
    .map_err(|e| ApiError::from_state(e.into(), rid))?;
    let providers = if let Some(ref gw) = state.gateway {
        gw.effective_providers().await
    } else {
        orbit_core::builtin_provider_presets()
            .into_iter()
            .map(orbit_gateway::resolve_provider_env)
            .collect()
    };
    let gw_ref = state.gateway.as_ref();
    let now = OffsetDateTime::now_utc();
    Ok(Json(orbit_protocol::ListProvidersResponse {
        providers: providers
            .into_iter()
            .map(|p| provider_to_dto(p, gw_ref, now))
            .collect(),
    }))
}

/// `GET /v1/providers/{provider_id}` — Fetch a single provider specification.
pub async fn get_provider(
    State(state): State<AppState>,
    Extension(principal): Extension<orbit_core::AuthPrincipal>,
    headers: HeaderMap,
    Path(provider_id): Path<String>,
) -> Result<Json<orbit_protocol::ProviderResponse>, ApiError> {
    let rid = req_id(&headers);
    orbit_core::authorize_action(
        &principal,
        &principal.tenant_id,
        orbit_core::AuthAction::ReadState,
    )
    .map_err(|e| ApiError::from_state(e.into(), rid))?;
    let providers = if let Some(ref gw) = state.gateway {
        gw.effective_providers().await
    } else {
        orbit_core::builtin_provider_presets()
            .into_iter()
            .map(orbit_gateway::resolve_provider_env)
            .collect()
    };
    let spec = providers
        .into_iter()
        .find(|p| p.provider_id == provider_id)
        .ok_or_else(|| {
            ApiError::from_state(
                orbit_state::StateError::NotFound(format!("provider '{provider_id}' not found")),
                rid,
            )
        })?;
    Ok(Json(provider_to_dto(
        spec,
        state.gateway.as_ref(),
        OffsetDateTime::now_utc(),
    )))
}

/// `POST /v1/providers` — Register or override a provider (raw API keys are never stored in DB).
pub async fn register_provider(
    State(state): State<AppState>,
    Extension(principal): Extension<orbit_core::AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::RegisterProviderRequest>,
) -> Result<(StatusCode, Json<orbit_protocol::ProviderResponse>), ApiError> {
    let rid = req_id(&headers);
    orbit_core::authorize_action(
        &principal,
        &principal.tenant_id,
        orbit_core::AuthAction::ManageTool,
    )
    .map_err(|e| ApiError::from_state(e.into(), rid))?;

    let builtin_preset = orbit_core::builtin_provider_presets()
        .into_iter()
        .find(|p| p.provider_id == req.provider_id);

    let spec = orbit_core::ProviderSpec {
        provider_id: req.provider_id,
        display_name: req.display_name,
        protocol: req.protocol,
        base_url: req.base_url,
        env_api_key_names: builtin_preset
            .as_ref()
            .map(|p| p.env_api_key_names.clone())
            .unwrap_or_default(),
        secret_prefixes: builtin_preset
            .as_ref()
            .map(|p| p.secret_prefixes.clone())
            .unwrap_or_default(),
        auth_scheme: req.auth_scheme,
        default_headers: req.default_headers,
        quirks: req.quirks,
        default_rpm: req.default_rpm,
        default_tpm: req.default_tpm,
        enabled: req.enabled,
        builtin: builtin_preset.is_some(),
    };
    orbit_core::validate_provider_spec(&spec).map_err(|e| ApiError::from_state(e.into(), rid))?;

    let now = OffsetDateTime::now_utc();
    let stored = state
        .store
        .upsert_provider(&principal.tenant_id, &spec, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if let Some(ref gw) = state.gateway {
        if stored.spec.default_rpm.is_some() || stored.spec.default_tpm.is_some() {
            gw.shaper().set_provider_limit(
                &stored.spec.provider_id,
                orbit_gateway::RateLimitConfig {
                    rpm: stored.spec.default_rpm.unwrap_or(600),
                    tpm: stored.spec.default_tpm.unwrap_or(1_000_000),
                    window: std::time::Duration::from_secs(60),
                },
            );
        }
    }

    let mut out_spec = stored.spec;
    if let Some(b) = builtin_preset {
        out_spec.env_api_key_names = b.env_api_key_names;
        out_spec.secret_prefixes = b.secret_prefixes;
    }
    Ok((
        StatusCode::CREATED,
        Json(provider_to_dto(out_spec, state.gateway.as_ref(), now)),
    ))
}

/// `POST /v1/models/{model_id}/health` — Update a model's runtime health status.
pub async fn set_model_health(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Path(model_id): Path<String>,
    Json(req): Json<SetModelHealthRequest>,
) -> Result<Json<ModelResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ManageWorker)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let updated = state
        .store
        .set_model_health(&model_id, req.health, OffsetDateTime::now_utc())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(model_to_dto(updated)))
}

/// `POST /v1/models/route` — Evaluate policy-driven model selection.
pub async fn route_model(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<RouteModelRequest>,
) -> Result<Json<RoutingDecisionResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(tid) = req.task_id {
        require_task_access(&state, &principal, tid, AuthAction::ReadState, rid).await?;
    }
    let now = OffsetDateTime::now_utc();
    let models: Vec<ModelSpec> = state
        .store
        .list_models()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .into_iter()
        .map(|m| m.spec)
        .collect();

    let cap_set = if let Some(tid) = req.task_id {
        state
            .store
            .list_capability_grants(tid)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?
    } else {
        // Dry-run evaluation without task_id grants every registered model
        let mut s = CapabilitySet::new();
        for m in &models {
            if let Ok(cap) =
                orbit_core::Capability::llm(&m.model_id, orbit_core::WildcardPolicy::Deny)
            {
                let _ = s.insert(CapabilityGrant {
                    id: GrantId::from_uuid(Uuid::new_v4()),
                    capability: cap,
                    expires_at: now + time::Duration::hours(1),
                    revoked: false,
                    bound_params: std::collections::BTreeMap::new(),
                });
            }
        }
        s
    };

    let dec = select_model(
        &models,
        &req.policy,
        &cap_set,
        req.budget_pressure_restrict_premium,
        now,
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    Ok(Json(RoutingDecisionResponse {
        selected_model_id: dec.selected_model_id,
        provider: dec.provider,
        cost_tier: dec.cost_tier,
        fallback_used: dec.fallback_used,
        budget_tier_restricted: dec.budget_tier_restricted,
        reason: dec.reason,
        skipped_models: dec.skipped_models,
        candidate_chain: dec.candidate_chain,
    }))
}

/// `POST /v1/context/compact` — Reversible prefix-preserving context compaction.
pub async fn compact_context(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::CompactContextRequest>,
) -> Result<Json<orbit_protocol::CompactContextResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    ensure_task_in_tenant(&state, &principal, &req.task_id, rid).await?;
    let gw = state.gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        )
    })?;
    let resp = gw
        .compact_context(req)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

/// `POST /v1/tools/search` — Capability-filtered BM25 tool search (`INV-06`).
pub async fn search_tools(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::SearchToolsRequest>,
) -> Result<Json<orbit_protocol::SearchToolsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::ReadState)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    ensure_task_in_tenant(&state, &principal, &req.task_id, rid).await?;
    let tgw = state.tool_gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("Tool gateway is not configured".into()),
            rid,
        )
    })?;
    let resp = tgw
        .search_tools(req)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

/// `POST /v1/tools/batch` — Bounded concurrent execution of validated read-only tools (`INV-05`).
pub async fn invoke_tool_batch(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::InvokeToolBatchRequest>,
) -> Result<Json<orbit_protocol::InvokeToolBatchResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::SubmitTask),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    ensure_task_in_tenant(&state, &principal, &req.task_id, rid).await?;
    let tgw = state.tool_gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("Tool gateway is not configured".into()),
            rid,
        )
    })?;
    let resp = tgw
        .invoke_batch(req)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

/// `POST /v1/quarantine/extract` — CaMeL-style QuarantinedReader (`Q-LLM`) tool-free extraction.
pub async fn quarantined_extract(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<orbit_protocol::QuarantinedExtractRequest>,
) -> Result<Json<orbit_protocol::QuarantinedExtractResponse>, ApiError> {
    let rid = req_id(&headers);
    require_task_access(
        &state,
        &principal,
        req.task_id,
        caller_action(&principal, AuthAction::SubmitTask),
        rid,
    )
    .await?;
    let Some(gw) = state.gateway.as_ref() else {
        return Err(ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        ));
    };
    let resp = gw
        .quarantined_extract(req, OffsetDateTime::now_utc())
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

#[derive(Debug, serde::Deserialize)]
pub struct ListGatewayRunsQuery {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `GET /v1/gateway/runs` — List recent gateway handoff runs for the caller's tenant.
pub async fn list_gateway_runs_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Query(q): Query<ListGatewayRunsQuery>,
) -> Result<Json<orbit_protocol::ListGatewayRunsResponse>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::ReadState),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let runs = state
        .store
        .list_gateway_runs_for_tenant(
            &principal.tenant_id,
            q.project_id.as_deref(),
            q.limit.unwrap_or(50),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(orbit_protocol::ListGatewayRunsResponse {
        runs: runs.into_iter().map(gateway_run_to_dto).collect(),
    }))
}

/// `GET /v1/gateway/runs/{run_id}` — Fetch metadata + lineage for one gateway run.
pub async fn get_gateway_run_handler(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    Path(run_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::GatewayRunDto>, ApiError> {
    let rid = req_id(&headers);
    authorize_action(
        &principal,
        &principal.tenant_id,
        caller_action(&principal, AuthAction::ReadState),
    )
    .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let run = state
        .store
        .get_gateway_run(&principal.tenant_id, &run_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::NotFound(format!("gateway run '{run_id}' not found")),
                rid,
            )
        })?;
    Ok(Json(gateway_run_to_dto(run)))
}
