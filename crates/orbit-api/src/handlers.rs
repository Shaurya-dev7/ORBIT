//! Stage 1 Axum HTTP/JSON handlers (`/v1/...`).

use std::sync::Arc;

use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use orbit_core::{
    authorize_action, compute_audit_bundle_digest, select_model, AgentId, AgentSpec, AgentStatus,
    AttemptEpoch, AuthAction, AuthPrincipal, BarrierId, BudgetLimits, CapabilityGrant,
    CapabilitySet, CheckpointRecord, ContentDigest, CoreError, EffectId, EffectStatus,
    EffectTransition, EventKind, ExecutionMode, GrantId, MessageId, ModelSpec, PlanId, Role,
    StateScope, StepKey, TaskId, TaskState, TaskTransitionTrigger, TenantId, TenantRecord,
    TenantStatus, ToolId, ToolSpec, VerificationId, WorkflowId, DEFAULT_TENANT_ID,
};
use orbit_gateway::{
    compute_tool_definition_digest, ContextBuilderService, GatewayError, LlmGateway,
    LlmProxyRequest, PlanningEngine, ToolGateway, ToolInvokeInput, VerificationEngine,
};
use orbit_protocol::{
    AcquireLeaseRequest, AgentResponse, ApiErrorResponse, ApiKeyDto, ApproveToolPinRequest,
    ArtifactSliceQuery, ArtifactSliceResponse, AuditExportResponse, BarrierResponse,
    BuildContextRequest, CancelTaskRequest, CheckpointDto, ContextBundleResponse,
    CreateApiKeyRequest, CreateApiKeyResponse, CreateBarrierRequest, CreatePlanRequest,
    CreateTenantRequest, DagEdgeDto, DashboardSummaryResponse, DeleteStateRequest, EffectResponse,
    EventItemDto, ExecutionEventsResponse, ExecutionPlanResponse, ExecutionResponse,
    HealthResponse, InvokeToolRequest, InvokeToolResponse, LeaseResponse, ListAgentsResponse,
    ListApiKeysResponse, ListContextBundlesResponse, ListEffectsResponse, ListPlansResponse,
    ListTasksResponse, ListTenantsResponse, ListToolsResponse, ListVerificationsResponse,
    ListWorkersResponse, MailboxMessageResponse, MetricsSnapshotResponse, ModelMetricsDto,
    ModelResponse, NackMessageRequest, PendingApprovalsResponse, PublishTopicRequest,
    PublishTopicResponse, PutStateRequest, ReceiveMailboxRequest, ReceiveMailboxResponse,
    RegisterAgentRequest, RegisterModelRequest, RegisterToolRequest, ReleaseLeaseRequest,
    RenewLeaseRequest, ReplayTaskRequest, ReplayTaskResponse, ResolveEffectRequest,
    ResolvedEffectTarget, RouteModelRequest, RoutingDecisionResponse, RunVerificationRequest,
    SendMailboxMessageRequest, SetModelHealthRequest, SetSupervisionPolicyRequest,
    SpawnChildTaskRequest, StateConflictRecordDto, StateEntryResponse, StateSummaryDto, StateTxOp,
    StateTxRequest, StateTxResponse, StorageHealthDto, SubmitCheckpointRequest, SubmitDagRequest,
    SubmitDagResponse, SubmitTaskRequest, SubscribeTopicRequest, TaskPriority, TaskResponse,
    TenantResponse, ToolMetricsDto, ToolResponse, TopicSubscriptionDto, TriggerReplanRequest,
    UnsubscribeTopicRequest, UpdateTenantRequest, VerificationResponse, WorkerDto, WorkerStatus,
    WorkflowSummaryResponse,
};
use orbit_state::{
    AcquireLeaseParams, ArtifactStore, CreateApiKeyParams, CreateBarrierParams,
    CreateReplayTaskParams, DagNodeInsertParams, DeleteStateParams, PublishTopicMessageParams,
    ReadStateParams, ReceiveMailboxParams, RecordEventParams, ReleaseLeaseParams, RenewLeaseParams,
    SendMailboxMessageParams, SpawnChildParams, StateCallerContext, StateError, StateStore,
    StateTxOperation, StateTxParams, StoredApiKey, StoredBarrier, StoredLease,
    StoredMailboxMessage, StoredModel, StoredStateEntry, SubmitDagParams, SubmitTaskParams,
    SubscribeTopicParams, WriteStateParams,
};
use orbit_worker::SupervisorHandle;
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::path::PathBuf;
use time::OffsetDateTime;
use uuid::Uuid;

/// Shared application state for `orbit-api`.
#[derive(Clone)]
pub struct AppState {
    pub store: Arc<dyn StateStore>,
    pub artifacts: Arc<dyn ArtifactStore>,
    pub supervisor: SupervisorHandle<dyn StateStore>,
    pub gateway: Option<Arc<LlmGateway<dyn StateStore>>>,
    pub tool_gateway: Option<Arc<ToolGateway<dyn StateStore>>>,
    pub planner: Option<Arc<PlanningEngine<dyn StateStore>>>,
    pub context_builder: Option<Arc<ContextBuilderService<dyn StateStore>>>,
    pub verifier: Option<Arc<VerificationEngine<dyn StateStore>>>,
    pub api_key: Option<String>,
    pub auth_config: crate::auth::AuthConfig,
    pub ui_dir: Option<PathBuf>,
    pub cors_origins: Vec<String>,
}

/// Standardized API error wrapper mapping `StateError`/`CoreError` deterministically to HTTP status codes.
pub struct ApiError {
    pub status: StatusCode,
    pub body: ApiErrorResponse,
}

impl ApiError {
    fn from_gateway(err: GatewayError, request_id: Option<Uuid>) -> Self {
        match err {
            GatewayError::Core(ce) => ApiError::from_state(StateError::Core(ce), request_id),
            GatewayError::State(se) => ApiError::from_state(se, request_id),
            GatewayError::CircuitBreakerTripped(_, count) => ApiError {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorResponse::new(
                    "CIRCUIT_BREAKER_TRIPPED",
                    format!("loop circuit breaker tripped after {count} identical calls"),
                    false,
                    request_id,
                ),
            },
            GatewayError::Upstream {
                status,
                message,
                retryable,
            } => ApiError {
                status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                body: ApiErrorResponse::new("UPSTREAM_ERROR", message, retryable, request_id),
            },
        }
    }

    fn from_state(err: StateError, request_id: Option<Uuid>) -> Self {
        match err {
            StateError::Core(core_err) => {
                let status = match &core_err {
                    CoreError::InvalidIdentifier { .. }
                    | CoreError::InvalidBudgetConfig { .. }
                    | CoreError::InvalidCapability { .. }
                    | CoreError::CheckpointIncompatible { .. }
                    | CoreError::CheckpointCorrupt { .. }
                    | CoreError::ToolSchemaValidationFailed { .. }
                    | CoreError::DagCycleDetected { .. }
                    | CoreError::DagInvalidReference { .. }
                    | CoreError::BarrierInvalidQuorum { .. }
                    | CoreError::MessageSchemaInvalid { .. }
                    | CoreError::InvalidTopicOrMailbox { .. }
                    | CoreError::PlanSchemaInvalid { .. }
                    | CoreError::PlanValidationFailed { .. }
                    | CoreError::VerificationFailed { .. }
                    | CoreError::ContextAssemblyFailed { .. } => StatusCode::BAD_REQUEST,
                    CoreError::CapabilityDenied { .. }
                    | CoreError::CapabilityEscalation { .. }
                    | CoreError::CapabilityEscalationDenied { .. }
                    | CoreError::CapabilityExpired { .. }
                    | CoreError::CapabilityRevoked { .. }
                    | CoreError::CapabilityCeilingExceeded { .. }
                    | CoreError::AgentNotActive { .. }
                    | CoreError::ReplayNetworkForbidden
                    | CoreError::ToolQuarantined { .. }
                    | CoreError::TaintPolicyBlocked { .. }
                    | CoreError::StateAccessDenied { .. }
                    | CoreError::SilentDowngradeForbidden { .. }
                    | CoreError::PlanCapabilityEscalation { .. }
                    | CoreError::PermissionDenied { .. }
                    | CoreError::TenantAccessDenied { .. }
                    | CoreError::TenantSuspended { .. } => StatusCode::FORBIDDEN,
                    CoreError::Unauthenticated { .. } | CoreError::ApiKeyInvalid { .. } => {
                        StatusCode::UNAUTHORIZED
                    }
                    CoreError::StaleEpoch { .. }
                    | CoreError::InvalidEpoch { .. }
                    | CoreError::InvalidTransition { .. }
                    | CoreError::AgentVersionConflict { .. }
                    | CoreError::IdempotencyConflict { .. }
                    | CoreError::InvalidEffectTransition { .. }
                    | CoreError::BlindRetryForbidden { .. }
                    | CoreError::ConflictStaleVersion { .. }
                    | CoreError::StateConflict { .. }
                    | CoreError::LeaseRequired { .. }
                    | CoreError::LeaseHeld { .. }
                    | CoreError::LeaseNotHeld { .. }
                    | CoreError::BudgetReservationMismatch { .. }
                    | CoreError::ReplayRecordingMissing { .. }
                    | CoreError::ReplayDivergence { .. }
                    | CoreError::ReplayForkPointNotFound { .. }
                    | CoreError::ToolDefinitionDrift { .. }
                    | CoreError::MessageNotDeliverable { .. }
                    | CoreError::PlanReplanLimitExceeded { .. }
                    | CoreError::PlanInvalidState { .. } => StatusCode::CONFLICT,
                    CoreError::BudgetReservationNotFound { .. }
                    | CoreError::ToolNotFound { .. }
                    | CoreError::BarrierNotFound { .. }
                    | CoreError::StateNotFound { .. }
                    | CoreError::LeaseNotFound { .. }
                    | CoreError::MessageNotFound { .. }
                    | CoreError::ModelNotFound { .. }
                    | CoreError::PlanNotFound { .. }
                    | CoreError::VerificationNotFound { .. }
                    | CoreError::TenantNotFound { .. } => StatusCode::NOT_FOUND,
                    CoreError::BudgetExceeded { .. } | CoreError::PlanBudgetExceeded { .. } => {
                        StatusCode::PAYMENT_REQUIRED
                    }
                    CoreError::RateLimited { .. }
                    | CoreError::Backpressure { .. }
                    | CoreError::VelocityWatchdogTripped { .. }
                    | CoreError::MailboxRateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
                    CoreError::TransientStore { .. } | CoreError::SandboxUnavailable { .. } => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                    CoreError::ToolTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
                    CoreError::EpochOverflow { .. }
                    | CoreError::BudgetOverflow { .. }
                    | CoreError::NoEligibleModel { .. }
                    | CoreError::SandboxPolicyViolation { .. }
                    | CoreError::SandboxQuotaExceeded { .. }
                    | CoreError::SandboxExecutionFailed { .. } => StatusCode::UNPROCESSABLE_ENTITY,
                };
                Self {
                    status,
                    body: ApiErrorResponse::from_core(&core_err, request_id),
                }
            }
            StateError::NotFound(msg) => Self {
                status: StatusCode::NOT_FOUND,
                body: ApiErrorResponse::new("NOT_FOUND", msg, false, request_id),
            },
            StateError::UnsupportedSqliteVersion { found, minimum } => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: ApiErrorResponse::new(
                    "UNSUPPORTED_SQLITE_VERSION",
                    format!("sqlite {found} < {minimum}"),
                    false,
                    request_id,
                ),
            },
            other => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                body: ApiErrorResponse::new("INTERNAL_ERROR", other.to_string(), false, request_id),
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

fn req_id(headers: &HeaderMap) -> Option<Uuid> {
    headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
}

fn agent_to_dto(spec: AgentSpec) -> AgentResponse {
    AgentResponse {
        agent_id: spec.agent_id,
        version: spec.version,
        name: spec.name,
        runtime: spec.runtime,
        entrypoint: spec.entrypoint,
        checkpoint_schema_version: spec.checkpoint_schema_version,
        status: spec.status,
        created_at: spec.created_at,
    }
}

fn priority_from_str(s: &str) -> TaskPriority {
    match s {
        "low" => TaskPriority::Low,
        "high" => TaskPriority::High,
        "critical" => TaskPriority::Critical,
        _ => TaskPriority::Normal,
    }
}

fn priority_to_str(p: TaskPriority) -> &'static str {
    match p {
        TaskPriority::Low => "low",
        TaskPriority::Normal => "normal",
        TaskPriority::High => "high",
        TaskPriority::Critical => "critical",
    }
}

fn stored_task_to_dto(t: orbit_state::StoredTask) -> TaskResponse {
    TaskResponse {
        task_id: t.record.id,
        workflow_id: t.record.workflow_id,
        agent_id: t.record.agent_id,
        agent_version: t.agent_version,
        state: t.record.state,
        attempt_epoch: t.record.attempt_epoch,
        priority: priority_from_str(&t.priority),
        budget_usage: t.budget_usage,
        output: t.output_json,
        deadline_at: t.deadline_at,
        required_tags: t.required_tags,
        parent_task_id: t.parent_task_id,
        dag_node_key: t.dag_node_key,
        supervision_restarts: t.supervision_restarts,
        created_at: t.record.created_at,
        updated_at: t.record.updated_at,
    }
}

fn barrier_to_dto(b: StoredBarrier) -> BarrierResponse {
    BarrierResponse {
        barrier_id: b.barrier_id,
        workflow_id: b.workflow_id,
        owner_task_id: b.owner_task_id,
        barrier_key: b.barrier_key,
        watched_task_ids: b.watched_task_ids,
        quorum_count: b.quorum_count,
        on_timeout: b.on_timeout,
        timeout_at: b.timeout_at,
        status: b.status,
        result: b.result_json,
        created_at: b.created_at,
        resolved_at: b.resolved_at,
    }
}

/// `GET /v1/health`
pub async fn health(
    State(state): State<AppState>,
    _headers: HeaderMap,
) -> (StatusCode, Json<HealthResponse>) {
    let storage = state.store.check_health(state.artifacts.as_ref()).await;
    let snap = state.supervisor.snapshot().await;
    let grpc_enabled = state.supervisor.grpc_enabled();
    let remote_workers_connected = state.supervisor.remote_workers_connected().await;

    let http_status = if storage.status == "unhealthy" {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };

    let configured_providers = if let Some(ref gw) = state.gateway {
        let providers = gw.effective_providers().await;
        Some(gw.vault().configured_provider_ids(&providers))
    } else {
        None
    };

    let resp = HealthResponse {
        status: if storage.status == "unhealthy" {
            "unhealthy".to_string()
        } else {
            "ok".to_string()
        },
        version: env!("CARGO_PKG_VERSION").to_string(),
        sqlite_version: storage.sqlite_version.clone(),
        wal_enabled: storage.journal_mode.eq_ignore_ascii_case("wal"),
        active_concurrency: snap.active_global,
        queued_count: snap.queued_count,
        storage: Some(StorageHealthDto {
            status: storage.status,
            sqlite_version: storage.sqlite_version,
            journal_mode: storage.journal_mode,
            reader_pool_ok: storage.reader_pool_ok,
            writer_pool_ok: storage.writer_pool_ok,
            integrity_ok: storage.integrity_ok,
            artifact_store_ok: storage.artifact_store_ok,
            synchronous_mode: storage.synchronous_mode,
            detail: storage.detail,
            backend: storage.backend,
            server_version: storage.server_version,
            artifact_backend: storage.artifact_backend,
        }),
        grpc_enabled: Some(grpc_enabled),
        remote_workers_connected: Some(remote_workers_connected),
        wasm_sandbox_enabled: Some(true),
        oci_sandbox_available: Some(
            orbit_sandbox::OciContainerExecutor::default()
                .is_available()
                .await,
        ),
        auth_mode: Some(state.auth_config.mode.as_str().to_string()),
        ui_enabled: Some(state.ui_dir.is_some()),
        configured_providers,
    };

    (http_status, Json(resp))
}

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

    state
        .store
        .register_agent(&spec)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        state
            .store
            .set_agent_tenant(spec.agent_id, &spec.version, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    Ok((StatusCode::CREATED, Json(agent_to_dto(spec))))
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

    Ok(Json(ListAgentsResponse {
        agents: agents.into_iter().map(agent_to_dto).collect(),
    }))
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
    if let Some(owner_tenant) = state
        .store
        .get_agent_tenant(aid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        if owner_tenant != principal.tenant_id {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::TenantAccessDenied {
                    principal_tenant: principal.tenant_id.to_string(),
                    target_tenant: owner_tenant.to_string(),
                }),
                rid,
            ));
        }
    }
    Ok(Json(ListAgentsResponse {
        agents: agents.into_iter().map(agent_to_dto).collect(),
    }))
}

/// `POST /v1/tasks`
pub async fn submit_task(
    State(state): State<AppState>,
    Extension(principal): Extension<AuthPrincipal>,
    headers: HeaderMap,
    Json(req): Json<SubmitTaskRequest>,
) -> Result<(StatusCode, Json<TaskResponse>), ApiError> {
    let rid = req_id(&headers);
    authorize_action(&principal, &principal.tenant_id, AuthAction::SubmitTask)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let now = OffsetDateTime::now_utc();

    state
        .supervisor
        .check_admission()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    state
        .store
        .ensure_workflow(req.workflow_id, &BudgetLimits::default(), now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    if let Some(policy) = req.supervision_policy {
        state
            .store
            .set_workflow_supervision_policy(req.workflow_id, policy, now)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    let mut caps = CapabilitySet::new();
    for g in &req.requested_capabilities {
        caps.insert(CapabilityGrant {
            id: g.grant_id,
            capability: g.capability.clone(),
            expires_at: g.expires_at,
            revoked: false,
        })
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    }

    let canonical_req = serde_json::to_vec(&req)
        .map_err(|e| ApiError::from_state(StateError::Serialization(e), rid))?;
    let digest = ContentDigest::new(hex::encode(Sha256::digest(&canonical_req)))
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let stored = state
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
            budget_limits: req.budget_override.unwrap_or_default(),
            deadline_at: req.deadline_at,
            required_tags: req.required_tags,
            now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    // If newly created, admit immediately to Queued and persist traceparent
    if stored.record.state == TaskState::Created {
        let tp = orbit_observability::inject_current_traceparent().or_else(|| {
            headers
                .get("traceparent")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        });
        if tp.is_some() {
            state
                .store
                .set_task_traceparent(stored.record.id, tp)
                .await
                .map_err(|e| ApiError::from_state(e, rid))?;
        }
        state
            .store
            .transition_task(stored.record.id, TaskTransitionTrigger::Admitted, None, now)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }
    if principal.tenant_id.as_str() != DEFAULT_TENANT_ID {
        state
            .store
            .set_workflow_tenant(stored.record.workflow_id, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
        state
            .store
            .set_task_tenant(stored.record.id, &principal.tenant_id)
            .await
            .map_err(|e| ApiError::from_state(e, rid))?;
    }

    let refreshed = state
        .store
        .get_task(stored.record.id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(StateError::NotFound("task disappeared".into()), rid)
        })?;

    Ok((StatusCode::CREATED, Json(stored_task_to_dto(refreshed))))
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
    if let Some(owner_tenant) = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        if owner_tenant != principal.tenant_id {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::TenantAccessDenied {
                    principal_tenant: principal.tenant_id.to_string(),
                    target_tenant: owner_tenant.to_string(),
                }),
                rid,
            ));
        }
    }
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
    if let Some(owner_tenant) = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        if owner_tenant != principal.tenant_id {
            return Err(ApiError::from_state(
                StateError::Core(CoreError::TenantAccessDenied {
                    principal_tenant: principal.tenant_id.to_string(),
                    target_tenant: owner_tenant.to_string(),
                }),
                rid,
            ));
        }
    }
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
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ExecutionResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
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
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
    Json(req): Json<ReplayTaskRequest>,
) -> Result<(StatusCode, Json<ReplayTaskResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let source_task_id = TaskId::from_uuid(execution_id);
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

    let queued = state
        .store
        .transition_task(stored.record.id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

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
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ExecutionEventsResponse>, ApiError> {
    let rid = req_id(&headers);
    let tid = TaskId::from_uuid(execution_id);
    let events = state
        .store
        .list_events_for_task(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let items = events
        .into_iter()
        .map(|ev| EventItemDto {
            seq_id: ev.seq_id,
            ts: ev.ts,
            workflow_id: ev.workflow_id,
            task_id: ev.task_id,
            attempt_epoch: ev.attempt_epoch,
            execution_mode: ev.execution_mode,
            kind: ev.kind,
            detail: serde_json::from_str(&ev.detail_json).unwrap_or(serde_json::Value::Null),
        })
        .collect();

    Ok(Json(ExecutionEventsResponse {
        execution_id,
        events: items,
    }))
}

/// `POST /v1/executions/{execution_id}/checkpoints`
pub async fn submit_checkpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
    Json(req): Json<SubmitCheckpointRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let cp = CheckpointRecord {
        task_id: TaskId::from_uuid(execution_id),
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
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<Vec<CheckpointDto>>, ApiError> {
    let rid = req_id(&headers);
    let cps = state
        .store
        .list_checkpoints(TaskId::from_uuid(execution_id))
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
    headers: HeaderMap,
    Path(execution_id): Path<Uuid>,
) -> Result<Json<ListEffectsResponse>, ApiError> {
    let rid = req_id(&headers);
    let effects = state
        .store
        .list_effects_for_task(TaskId::from_uuid(execution_id))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(ListEffectsResponse {
        effects: effects
            .into_iter()
            .map(|e| EffectResponse {
                effect_id: e.effect_id,
                task_id: e.task_id,
                attempt_epoch: e.attempt_epoch,
                status: e.status,
                idempotency_key: e.idempotency_key,
                receipt_ref: e.receipt_ref,
                updated_at: e.updated_at,
            })
            .collect(),
    }))
}

/// `POST /v1/effects/{effect_id}/resolve`
pub async fn resolve_effect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(effect_id): Path<Uuid>,
    Json(req): Json<ResolveEffectRequest>,
) -> Result<Json<EffectResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let eid = EffectId::from_uuid(effect_id);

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
            }
        }
    }

    Ok(Json(EffectResponse {
        effect_id: updated.effect_id,
        task_id: updated.task_id,
        attempt_epoch: updated.attempt_epoch,
        status: updated.status,
        idempotency_key: updated.idempotency_key,
        receipt_ref: updated.receipt_ref,
        updated_at: updated.updated_at,
    }))
}

fn stored_worker_to_dto(w: orbit_state::StoredWorker) -> WorkerDto {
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
    headers: HeaderMap,
) -> Result<Json<ListWorkersResponse>, ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Path(worker_id): Path<Uuid>,
    body: Option<Json<orbit_protocol::DrainWorkerRequest>>,
) -> Result<Json<WorkerDto>, ApiError> {
    let rid = req_id(&headers);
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

/// `POST /v1/tasks/{task_id}/preempt`
pub async fn preempt_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<Uuid>,
    body: Option<Json<orbit_protocol::PreemptTaskRequest>>,
) -> Result<Json<TaskResponse>, ApiError> {
    let rid = req_id(&headers);
    let reason = body
        .map(|b| b.0.reason)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "preempted via HTTP API".to_string());
    let tid = TaskId::from_uuid(task_id);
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
    headers: HeaderMap,
    Path((task_id, grant_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    state
        .store
        .revoke_capability_grant(
            TaskId::from_uuid(task_id),
            GrantId::from_uuid(grant_id),
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/llm/chat/completions` — OpenAI-compatible mandatory LLM syscall gateway.
pub async fn llm_chat_completions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    let rid = req_id(&headers);
    let gw = state.gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("LLM gateway is not configured".into()),
            rid,
        )
    })?;

    let task_id_str = headers
        .get("x-orbit-task-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "missing X-Orbit-Task-Id header".into(),
                }),
                rid,
            )
        })?;
    let task_uuid = Uuid::parse_str(task_id_str).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: "invalid X-Orbit-Task-Id UUID".into(),
            }),
            rid,
        )
    })?;

    let epoch_val = headers
        .get("x-orbit-attempt-epoch")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "missing or invalid X-Orbit-Attempt-Epoch header".into(),
                }),
                rid,
            )
        })?;

    let step_key = headers
        .get("x-orbit-step-key")
        .and_then(|v| v.to_str().ok())
        .map(StepKey::new)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;

    let priority = headers
        .get("x-orbit-priority")
        .and_then(|v| v.to_str().ok())
        .map(priority_from_str)
        .unwrap_or(TaskPriority::Normal);

    let proxy_res = gw
        .chat_completions(LlmProxyRequest {
            task_id: TaskId::from_uuid(task_uuid),
            attempt_epoch: AttemptEpoch::new(epoch_val),
            step_key,
            priority,
            body,
        })
        .await
        .map_err(|e| match e {
            GatewayError::Core(ce) => ApiError::from_state(StateError::Core(ce), rid),
            GatewayError::State(se) => ApiError::from_state(se, rid),
            GatewayError::CircuitBreakerTripped(_, count) => ApiError {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorResponse::new(
                    "CIRCUIT_BREAKER_TRIPPED",
                    format!("loop circuit breaker tripped after {count} identical calls"),
                    false,
                    rid,
                ),
            },
            GatewayError::Upstream {
                status,
                message,
                retryable,
            } => ApiError {
                status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                body: ApiErrorResponse::new("UPSTREAM_ERROR", message, retryable, rid),
            },
        })?;

    let mut resp = Json(proxy_res.body).into_response();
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
    let mode_str = match proxy_res.execution_mode {
        ExecutionMode::Live => "live",
        ExecutionMode::RecordedReplay => "recorded_replay",
        ExecutionMode::HybridFork => "hybrid_fork",
    };
    if let Ok(val) = axum::http::HeaderValue::from_str(mode_str) {
        resp.headers_mut().insert("x-orbit-execution-mode", val);
    }
    Ok(resp)
}

fn tool_to_dto(spec: ToolSpec) -> ToolResponse {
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

fn decode_base64_bytes(input: &str) -> Result<Vec<u8>, StateError> {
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
    headers: HeaderMap,
    Json(req): Json<RegisterToolRequest>,
) -> Result<(StatusCode, Json<ToolResponse>), ApiError> {
    let rid = req_id(&headers);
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
        quarantined: false,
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

    Ok((StatusCode::CREATED, Json(tool_to_dto(spec))))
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
    headers: HeaderMap,
    Path(tool_id): Path<Uuid>,
    Json(req): Json<ApproveToolPinRequest>,
) -> Result<Json<ToolResponse>, ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let updated = state
        .store
        .approve_tool_pin(
            ToolId::from_uuid(tool_id),
            &req.pinned_definition_digest,
            now,
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(tool_to_dto(updated)))
}

/// `POST /v1/tools/invoke`
pub async fn invoke_tool(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<InvokeToolRequest>,
) -> Result<Json<InvokeToolResponse>, ApiError> {
    let rid = req_id(&headers);
    let tgw = state.tool_gateway.as_ref().ok_or_else(|| {
        ApiError::from_state(
            StateError::NotFound("Tool gateway is not configured".into()),
            rid,
        )
    })?;

    let task_id_str = headers
        .get("x-orbit-task-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "missing X-Orbit-Task-Id header".into(),
                }),
                rid,
            )
        })?;
    let task_uuid = Uuid::parse_str(task_id_str).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: "invalid X-Orbit-Task-Id UUID".into(),
            }),
            rid,
        )
    })?;
    let epoch_val = headers
        .get("x-orbit-attempt-epoch")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "missing or invalid X-Orbit-Attempt-Epoch header".into(),
                }),
                rid,
            )
        })?;

    let resp = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: TaskId::from_uuid(task_uuid),
            attempt_epoch: AttemptEpoch::new(epoch_val),
            req,
        })
        .await
        .map_err(|e| match e {
            GatewayError::Core(ce) => ApiError::from_state(StateError::Core(ce), rid),
            GatewayError::State(se) => ApiError::from_state(se, rid),
            GatewayError::CircuitBreakerTripped(_, count) => ApiError {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorResponse::new(
                    "CIRCUIT_BREAKER_TRIPPED",
                    format!("loop circuit breaker tripped after {count} identical calls"),
                    false,
                    rid,
                ),
            },
            GatewayError::Upstream {
                status,
                message,
                retryable,
            } => ApiError {
                status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                body: ApiErrorResponse::new("UPSTREAM_ERROR", message, retryable, rid),
            },
        })?;

    Ok(Json(resp))
}

/// `GET /v1/artifacts/{digest}/slice`
pub async fn get_artifact_slice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(digest_str): Path<String>,
    Query(query): Query<ArtifactSliceQuery>,
) -> Result<Json<ArtifactSliceResponse>, ApiError> {
    let rid = req_id(&headers);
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

/// `GET /v1/metrics`
pub async fn get_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<MetricsSnapshotResponse>, ApiError> {
    let rid = req_id(&headers);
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

fn extract_epoch_header(headers: &HeaderMap, rid: Option<Uuid>) -> Result<AttemptEpoch, ApiError> {
    let val = headers
        .get("x-orbit-attempt-epoch")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "missing or invalid X-Orbit-Attempt-Epoch header".into(),
                }),
                rid,
            )
        })?;
    Ok(AttemptEpoch::new(val))
}

fn extract_task_header(headers: &HeaderMap, rid: Option<Uuid>) -> Result<TaskId, ApiError> {
    let s = headers
        .get("x-orbit-task-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::InvalidIdentifier {
                    reason: "missing X-Orbit-Task-Id header".into(),
                }),
                rid,
            )
        })?;
    let u = Uuid::parse_str(s).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: "invalid X-Orbit-Task-Id UUID".into(),
            }),
            rid,
        )
    })?;
    Ok(TaskId::from_uuid(u))
}

/// `POST /v1/workflows/dag` — Atomically validates acyclicity and persists a workflow DAG.
pub async fn submit_dag(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SubmitDagRequest>,
) -> Result<(StatusCode, Json<SubmitDagResponse>), ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
) -> Result<Json<WorkflowSummaryResponse>, ApiError> {
    let rid = req_id(&headers);
    let summary = state
        .store
        .get_workflow_summary(orbit_core::WorkflowId::from_uuid(workflow_id))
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
            })
            .collect(),
        barriers: summary.barriers.into_iter().map(barrier_to_dto).collect(),
    }))
}

/// `POST /v1/tasks/{task_id}/children` — Dynamic child spawn with capability attenuation & taint inheritance.
pub async fn spawn_child_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(parent_task_id): Path<Uuid>,
    Json(req): Json<SpawnChildTaskRequest>,
) -> Result<(StatusCode, Json<TaskResponse>), ApiError> {
    let rid = req_id(&headers);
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
            parent_task_id: TaskId::from_uuid(parent_task_id),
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

    Ok((StatusCode::CREATED, Json(stored_task_to_dto(stored))))
}

/// `POST /v1/barriers` — Creates a fan-out / fan-in quorum barrier owned by a running task.
pub async fn create_barrier(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateBarrierRequest>,
) -> Result<(StatusCode, Json<BarrierResponse>), ApiError> {
    let rid = req_id(&headers);
    let now = OffsetDateTime::now_utc();
    let owner_task_id = extract_task_header(&headers, rid)?;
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
    headers: HeaderMap,
    Path(barrier_id): Path<Uuid>,
) -> Result<Json<BarrierResponse>, ApiError> {
    let rid = req_id(&headers);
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

fn state_entry_to_dto(e: StoredStateEntry) -> StateEntryResponse {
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
    }
}

fn lease_to_dto(l: StoredLease) -> LeaseResponse {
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

fn extract_optional_task_caller(
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<StateCallerContext, ApiError> {
    if headers.contains_key("x-orbit-task-id") {
        let tid = extract_task_header(headers, rid)?;
        let epoch = extract_epoch_header(headers, rid)?;
        Ok(StateCallerContext {
            task_id: Some(tid),
            attempt_epoch: Some(epoch),
            principals: Vec::new(),
        })
    } else {
        Ok(StateCallerContext {
            task_id: None,
            attempt_epoch: None,
            principals: vec!["operator".to_string()],
        })
    }
}

fn extract_required_task_caller(
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<(TaskId, AttemptEpoch, StateCallerContext), ApiError> {
    let tid = extract_task_header(headers, rid)?;
    let epoch = extract_epoch_header(headers, rid)?;
    Ok((
        tid,
        epoch,
        StateCallerContext {
            task_id: Some(tid),
            attempt_epoch: Some(epoch),
            principals: Vec::new(),
        },
    ))
}

/// `GET /v1/state` — List versioned blackboard keys.
pub async fn list_shared_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ListStateQuery>,
) -> Result<Json<Vec<StateSummaryDto>>, ApiError> {
    let rid = req_id(&headers);
    let scope = q
        .scope_kind
        .as_deref()
        .map(StateScope::parse)
        .transpose()
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let rows = state
        .store
        .list_shared_state(scope, q.scope_id, OffsetDateTime::now_utc())
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| StateSummaryDto {
                scope: r.scope,
                scope_id: r.scope_id,
                key: r.key,
                version: r.version,
                conflict_policy: r.conflict_policy,
                offloaded: r.offloaded,
                expires_at: r.expires_at,
                updated_at: r.updated_at,
            })
            .collect(),
    ))
}

/// `GET /v1/state/{scope_kind}/{scope_id}/{key}` — Read versioned blackboard entry (propagating taint).
pub async fn get_shared_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((scope_kind, scope_id, key)): Path<(String, String, String)>,
) -> Result<Json<StateEntryResponse>, ApiError> {
    let rid = req_id(&headers);
    let scope = StateScope::parse(&scope_kind)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let caller = extract_optional_task_caller(&headers, rid)?;
    let entry = state
        .store
        .read_shared_state(ReadStateParams {
            scope,
            scope_id: scope_id.clone(),
            key: key.clone(),
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
        .ok_or_else(|| {
            ApiError::from_state(
                StateError::Core(CoreError::StateNotFound {
                    scope: format!("{}.{scope_id}", scope.as_str()),
                    key,
                }),
                rid,
            )
        })?;
    Ok(Json(state_entry_to_dto(entry)))
}

/// `PUT /v1/state/{scope_kind}/{scope_id}/{key}` — CAS / conflict-policy blackboard write.
pub async fn put_shared_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((scope_kind, scope_id, key)): Path<(String, String, String)>,
    Json(req): Json<PutStateRequest>,
) -> Result<Json<StateEntryResponse>, ApiError> {
    let rid = req_id(&headers);
    let scope = StateScope::parse(&scope_kind)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let (_tid, _epoch, caller) = extract_required_task_caller(&headers, rid)?;
    let entry = state
        .store
        .write_shared_state(WriteStateParams {
            scope,
            scope_id,
            key,
            value: req.value,
            expected_version: req.expected_version,
            conflict_policy: req.conflict_policy,
            acl: req.acl,
            base_value: req.base_value,
            ttl_seconds: req.ttl_seconds,
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(state_entry_to_dto(entry)))
}

/// `DELETE /v1/state/{scope_kind}/{scope_id}/{key}` — Fenced blackboard key deletion.
pub async fn delete_shared_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((scope_kind, scope_id, key)): Path<(String, String, String)>,
    body: Option<Json<DeleteStateRequest>>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let scope = StateScope::parse(&scope_kind)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let (_tid, _epoch, caller) = extract_required_task_caller(&headers, rid)?;
    let expected_version = body.and_then(|Json(b)| b.expected_version);
    state
        .store
        .delete_shared_state(DeleteStateParams {
            scope,
            scope_id,
            key,
            expected_version,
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
    headers: HeaderMap,
    Json(req): Json<StateTxRequest>,
) -> Result<Json<StateTxResponse>, ApiError> {
    let rid = req_id(&headers);
    let (_tid, _epoch, caller) = extract_required_task_caller(&headers, rid)?;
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
            } => StateTxOperation::Put {
                scope,
                scope_id,
                key,
                value,
                expected_version,
                conflict_policy,
                acl,
                base_value,
                ttl_seconds,
            },
            StateTxOp::Delete {
                scope,
                scope_id,
                key,
                expected_version,
            } => StateTxOperation::Delete {
                scope,
                scope_id,
                key,
                expected_version,
            },
        })
        .collect();

    let res = state
        .store
        .commit_state_transaction(StateTxParams {
            operations,
            caller,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    Ok(Json(StateTxResponse {
        results: res.results.into_iter().map(state_entry_to_dto).collect(),
        deleted_keys: res.deleted_keys,
    }))
}

/// `GET /v1/state/conflicts` — Query recorded state conflict ledger entries.
pub async fn list_state_conflicts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ListConflictsQuery>,
) -> Result<Json<Vec<StateConflictRecordDto>>, ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Json(req): Json<AcquireLeaseRequest>,
) -> Result<Json<LeaseResponse>, ApiError> {
    let rid = req_id(&headers);
    let (task_id, attempt_epoch, _) = extract_required_task_caller(&headers, rid)?;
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
    headers: HeaderMap,
    Json(req): Json<RenewLeaseRequest>,
) -> Result<Json<LeaseResponse>, ApiError> {
    let rid = req_id(&headers);
    let (task_id, attempt_epoch, _) = extract_required_task_caller(&headers, rid)?;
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
    headers: HeaderMap,
    Json(req): Json<ReleaseLeaseRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let (task_id, attempt_epoch, _) = extract_required_task_caller(&headers, rid)?;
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
    headers: HeaderMap,
) -> Result<Json<Vec<LeaseResponse>>, ApiError> {
    let rid = req_id(&headers);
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

fn mailbox_msg_to_dto(m: StoredMailboxMessage) -> MailboxMessageResponse {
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
    headers: HeaderMap,
    Json(req): Json<SendMailboxMessageRequest>,
) -> Result<(StatusCode, Json<MailboxMessageResponse>), ApiError> {
    let rid = req_id(&headers);
    let sender_task_id = extract_task_header(&headers, rid)?;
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
    headers: HeaderMap,
    Json(req): Json<SubscribeTopicRequest>,
) -> Result<Json<TopicSubscriptionDto>, ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Json(req): Json<UnsubscribeTopicRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    let wf_id = if let Some(w) = req.workflow_id {
        w
    } else {
        let tid = extract_task_header(&headers, rid)?;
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
    headers: HeaderMap,
    Json(req): Json<PublishTopicRequest>,
) -> Result<Json<PublishTopicResponse>, ApiError> {
    let rid = req_id(&headers);
    let sender_task_id = extract_task_header(&headers, rid)?;
    let sender_epoch = extract_epoch_header(&headers, rid)?;
    let topic_c = req.topic.clone();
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
            now: OffsetDateTime::now_utc(),
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(PublishTopicResponse {
        topic: topic_c,
        published_count: ids.len(),
        message_ids: ids,
    }))
}

/// `POST /v1/mailboxes/{mailbox_id}/receive` — Claim & deliver pending messages (with taint propagation).
pub async fn receive_mailbox_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(mailbox_id): Path<String>,
    body: Option<Json<ReceiveMailboxRequest>>,
) -> Result<Json<ReceiveMailboxResponse>, ApiError> {
    let rid = req_id(&headers);
    let reader_task_id = extract_task_header(&headers, rid)?;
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
    headers: HeaderMap,
    Path(message_id): Path<Uuid>,
) -> Result<Json<MailboxMessageResponse>, ApiError> {
    let rid = req_id(&headers);
    let task_id = extract_task_header(&headers, rid)?;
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
    headers: HeaderMap,
    Path(message_id): Path<Uuid>,
    body: Option<Json<NackMessageRequest>>,
) -> Result<Json<MailboxMessageResponse>, ApiError> {
    let rid = req_id(&headers);
    let task_id = extract_task_header(&headers, rid)?;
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
    headers: HeaderMap,
    Query(q): Query<DlqQuery>,
) -> Result<Json<Vec<MailboxMessageResponse>>, ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
    Json(req): Json<SetSupervisionPolicyRequest>,
) -> Result<StatusCode, ApiError> {
    let rid = req_id(&headers);
    state
        .store
        .set_workflow_supervision_policy(
            WorkflowId::from_uuid(workflow_id),
            req.policy,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(StatusCode::NO_CONTENT)
}

fn model_to_dto(m: StoredModel) -> ModelResponse {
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
    headers: HeaderMap,
    Json(req): Json<RegisterModelRequest>,
) -> Result<(StatusCode, Json<ModelResponse>), ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
) -> Result<Json<orbit_protocol::ListModelsResponse>, ApiError> {
    let rid = req_id(&headers);
    let models = state
        .store
        .list_models()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(orbit_protocol::ListModelsResponse {
        models: models.into_iter().map(model_to_dto).collect(),
    }))
}

fn provider_to_dto(
    spec: orbit_core::ProviderSpec,
    gateway: Option<&Arc<orbit_gateway::LlmGateway<dyn orbit_state::StateStore>>>,
) -> orbit_protocol::ProviderResponse {
    let configured = gateway.is_some_and(|gw| gw.vault().is_provider_configured(&spec));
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
    Ok(Json(orbit_protocol::ListProvidersResponse {
        providers: providers
            .into_iter()
            .map(|p| provider_to_dto(p, gw_ref))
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
    Ok(Json(provider_to_dto(spec, state.gateway.as_ref())))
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
        Json(provider_to_dto(out_spec, state.gateway.as_ref())),
    ))
}

/// `POST /v1/models/{model_id}/health` — Update a model's runtime health status.
pub async fn set_model_health(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(model_id): Path<String>,
    Json(req): Json<SetModelHealthRequest>,
) -> Result<Json<ModelResponse>, ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Json(req): Json<RouteModelRequest>,
) -> Result<Json<RoutingDecisionResponse>, ApiError> {
    let rid = req_id(&headers);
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

fn require_planner(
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
    let planner = require_planner(&state, rid)?;
    let now = OffsetDateTime::now_utc();
    let resp = planner
        .create_plan(req, now)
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
    headers: HeaderMap,
) -> Result<Json<ListPlansResponse>, ApiError> {
    let rid = req_id(&headers);
    let planner = require_planner(&state, rid)?;
    let plans = planner
        .list_plans()
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListPlansResponse { plans }))
}

/// `GET /v1/plans/{plan_id}` — Fetch an execution plan and its immutable revision history.
pub async fn get_plan(
    State(state): State<AppState>,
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

/// `POST /v1/plans/{plan_id}/approve` — Approve a `paused_for_approval` plan and submit its DAG.
pub async fn approve_plan(
    State(state): State<AppState>,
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
    let now = OffsetDateTime::now_utc();
    let resp = planner
        .approve_plan(parsed_id, now)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

/// `POST /v1/plans/{plan_id}/replan` — Trigger bounded replanning after a recoverable failure.
pub async fn replan_workflow(
    State(state): State<AppState>,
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
    let now = OffsetDateTime::now_utc();
    let resp = planner
        .replan_workflow(parsed_id, req, now)
        .await
        .map_err(|e| ApiError::from_gateway(e, rid))?;
    Ok(Json(resp))
}

fn require_context_builder(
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

fn require_verifier(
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
    headers: HeaderMap,
    Json(req): Json<BuildContextRequest>,
) -> Result<(StatusCode, Json<ContextBundleResponse>), ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
) -> Result<Json<ListContextBundlesResponse>, ApiError> {
    let rid = req_id(&headers);
    let cb = require_context_builder(&state, rid)?;
    let bundles = cb
        .list_bundles(WorkflowId::from_uuid(workflow_id))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListContextBundlesResponse { bundles }))
}

/// `POST /v1/verifications/run` — Execute deterministic and/or LLM-judge verification checks.
pub async fn run_verification(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RunVerificationRequest>,
) -> Result<(StatusCode, Json<VerificationResponse>), ApiError> {
    let rid = req_id(&headers);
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
    headers: HeaderMap,
    Path(verification_id): Path<Uuid>,
) -> Result<Json<VerificationResponse>, ApiError> {
    let rid = req_id(&headers);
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
    Ok(Json(VerificationResponse {
        verification,
        replan_triggered_plan: None,
    }))
}

/// `GET /v1/workflows/{workflow_id}/verifications` — List verifications for a workflow.
pub async fn list_verifications(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(workflow_id): Path<Uuid>,
) -> Result<Json<ListVerificationsResponse>, ApiError> {
    let rid = req_id(&headers);
    let verifier = require_verifier(&state, rid)?;
    let verifications = verifier
        .list_verifications(WorkflowId::from_uuid(workflow_id))
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    Ok(Json(ListVerificationsResponse { verifications }))
}

// ── Phase 6 Step 6.1: Multi-Tenancy, API Keys & Audit Export Handlers ────────

fn stored_api_key_to_dto(k: StoredApiKey) -> ApiKeyDto {
    ApiKeyDto {
        key_id: k.key_id,
        tenant_id: k.tenant_id,
        name: k.name,
        key_prefix: k.key_prefix,
        roles: k.roles,
        expires_at: k.expires_at,
        revoked_at: k.revoked_at,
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
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let _ = state
        .store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await;
    let _ = state
        .store
        .record_tenant_event(
            &created.tenant_id,
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TenantCreated,
                detail: serde_json::json!({
                    "tenant_id": created.tenant_id.as_str(),
                    "created_by": principal.subject,
                }),
            },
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
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let _ = state
        .store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await;
    let _ = state
        .store
        .record_tenant_event(
            &tid,
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TenantUpdated,
                detail: serde_json::json!({
                    "tenant_id": tid.as_str(),
                    "status": updated.status,
                    "updated_by": principal.subject,
                }),
            },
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

    let now = OffsetDateTime::now_utc();
    let expires_at = req
        .expires_in_seconds
        .map(|s| now + time::Duration::seconds(s as i64));
    let (plaintext_key, key_prefix, key_hash_sha256) = crate::auth::generate_orbit_api_key();
    let key_id = Uuid::new_v4();
    let stored = state
        .store
        .create_api_key(CreateApiKeyParams {
            key_id,
            tenant_id: req.tenant_id.clone(),
            name: req.name,
            key_prefix,
            key_hash_sha256,
            roles: req.roles,
            expires_at,
            created_at: now,
        })
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let _ = state
        .store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await;
    let _ = state
        .store
        .record_tenant_event(
            &req.tenant_id,
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::ApiKeyIssued,
                detail: serde_json::json!({
                    "key_id": stored.key_id,
                    "key_prefix": stored.key_prefix,
                    "issued_by": principal.subject,
                }),
            },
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

    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let _ = state
        .store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await;
    let _ = state
        .store
        .record_tenant_event(
            &target_tenant,
            RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::ApiKeyRevoked,
                detail: serde_json::json!({
                    "key_id": revoked.key_id,
                    "revoked_by": principal.subject,
                }),
            },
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
    let event_dtos: Vec<EventItemDto> = events
        .into_iter()
        .map(|ev| EventItemDto {
            seq_id: ev.seq_id,
            ts: ev.ts,
            workflow_id: ev.workflow_id,
            task_id: ev.task_id,
            attempt_epoch: ev.attempt_epoch,
            execution_mode: ev.execution_mode,
            kind: ev.kind,
            detail: serde_json::from_str(&ev.detail_json)
                .unwrap_or(serde_json::Value::String(ev.detail_json)),
        })
        .collect();
    let mut jsonl = Vec::new();
    for ev in &event_dtos {
        if let Ok(line) = serde_json::to_string(ev) {
            jsonl.extend_from_slice(line.as_bytes());
            jsonl.push(b'\n');
        }
    }
    let bundle_digest = compute_audit_bundle_digest(&jsonl);
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    let _ = state
        .store
        .ensure_workflow(wf, &BudgetLimits::default(), exported_at)
        .await;
    let _ = state
        .store
        .record_tenant_event(
            &principal.tenant_id,
            RecordEventParams {
                ts: exported_at,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::AuditExported,
                detail: serde_json::json!({
                    "event_count": event_count,
                    "bundle_digest": bundle_digest.as_str(),
                    "exported_by": principal.subject,
                }),
            },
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

// ── Phase 6 Step 6.3: Dashboard Summary, Pending Approvals, SSE & SPA Hosting ─

fn event_to_dto(ev: orbit_core::EventRecord) -> EventItemDto {
    EventItemDto {
        seq_id: ev.seq_id,
        ts: ev.ts,
        workflow_id: ev.workflow_id,
        task_id: ev.task_id,
        attempt_epoch: ev.attempt_epoch,
        execution_mode: ev.execution_mode,
        kind: ev.kind,
        detail: serde_json::from_str(&ev.detail_json)
            .unwrap_or(serde_json::Value::String(ev.detail_json)),
    }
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
    let Json(metrics_resp) = get_metrics(State(state.clone()), headers.clone()).await?;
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
            TaskState::Paused => paused_tasks_count += 1,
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
            .list_plans()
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

    let all_events = state
        .store
        .export_audit_events(&principal.tenant_id, None, 10_000)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    let recent_events: Vec<EventItemDto> = all_events
        .into_iter()
        .rev()
        .take(25)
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
        .map(|e| EffectResponse {
            effect_id: e.effect_id,
            task_id: e.task_id,
            attempt_epoch: e.attempt_epoch,
            status: e.status,
            idempotency_key: e.idempotency_key,
            receipt_ref: e.receipt_ref,
            updated_at: e.updated_at,
        })
        .collect();

    let pending_plans = if let Some(planner) = &state.planner {
        planner
            .list_plans()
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
    let poll_dur = std::time::Duration::from_millis(query.poll_ms.unwrap_or(250).clamp(50, 5000));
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
                        }
                    }
                }
                Err(_) => {
                    if tx.is_closed() {
                        return;
                    }
                }
            }
            tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(poll_dur) => {}
            }
        }
    });

    Ok(Sse::new(tokio_stream::wrappers::ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

fn content_type_for_path(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// `GET /v1/openapi.json` — Canonical OpenAPI 3.1.0 specification.
pub async fn get_openapi_v1() -> Response {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        orbit_protocol::OPENAPI_V1_JSON,
    )
        .into_response()
}

/// Static SPA fallback when `--ui-dir` is configured (keeps `/v1/*` 404s as JSON).
pub async fn serve_spa_or_404(State(state): State<AppState>, uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/v1") {
        return (
            StatusCode::NOT_FOUND,
            Json(ApiErrorResponse::new(
                "NOT_FOUND",
                format!("endpoint {path} not found"),
                false,
                None,
            )),
        )
            .into_response();
    }

    let Some(ui_root) = &state.ui_dir else {
        return (
            StatusCode::NOT_FOUND,
            Json(ApiErrorResponse::new(
                "NOT_FOUND",
                "UI hosting is not enabled",
                false,
                None,
            )),
        )
            .into_response();
    };

    if path.contains("..") || path.contains('\\') || path.contains('\0') {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiErrorResponse::new(
                "FORBIDDEN",
                "invalid asset path",
                false,
                None,
            )),
        )
            .into_response();
    }

    let Ok(canon_root) = std::fs::canonicalize(ui_root) else {
        return (
            StatusCode::NOT_FOUND,
            Json(ApiErrorResponse::new(
                "NOT_FOUND",
                "UI directory not found",
                false,
                None,
            )),
        )
            .into_response();
    };

    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let candidate = canon_root.join(rel);
    let target = match std::fs::canonicalize(&candidate) {
        Ok(c) if c.starts_with(&canon_root) && c.is_file() => c,
        _ => {
            let index = canon_root.join("index.html");
            match std::fs::canonicalize(&index) {
                Ok(c) if c.starts_with(&canon_root) && c.is_file() => c,
                _ => {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(ApiErrorResponse::new(
                            "NOT_FOUND",
                            "index.html not found",
                            false,
                            None,
                        )),
                    )
                        .into_response();
                }
            }
        }
    };

    match tokio::fs::read(&target).await {
        Ok(bytes) => {
            let ctype = content_type_for_path(&target);
            ([(header::CONTENT_TYPE, ctype)], bytes).into_response()
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(ApiErrorResponse::new(
                "NOT_FOUND",
                "failed to read UI asset",
                false,
                None,
            )),
        )
            .into_response(),
    }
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
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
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
        },
        safety_shield: orbit_protocol::SafetyShieldDto {
            crashes_recovered: data.safety_shield.crashes_recovered,
            outcome_unknown_paused: data.safety_shield.outcome_unknown_paused,
            watchdog_loops_stopped: data.safety_shield.watchdog_loops_stopped,
            taint_blocks: data.safety_shield.taint_blocks,
            mcp_rugpulls_quarantined: data.safety_shield.mcp_rugpulls_quarantined,
            capability_denials: data.safety_shield.capability_denials,
            provider_failovers: data.safety_shield.provider_failovers,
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

    state
        .store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    state
        .store
        .set_workflow_tenant(wf_id, &principal.tenant_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;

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
                cost_nano_usd: orbit_core::NanoUsd::new(180_000).unwrap(),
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
