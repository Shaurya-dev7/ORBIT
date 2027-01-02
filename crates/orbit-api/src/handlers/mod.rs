//! Stage 1 Axum HTTP/JSON handlers (`/v1/...`).

use std::sync::Arc;

use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use orbit_core::{
    authorize_action, compute_audit_bundle_digest, evaluate_goal_complexity, select_model, AgentId,
    AgentRoleCard, AgentSpec, AgentStatus, AttemptEpoch, AuthAction, AuthPrincipal, BarrierId,
    BudgetLimits, CapabilityGrant, CapabilitySet, CheckpointRecord, ContentDigest, CoreError,
    EffectId, EffectStatus, EffectTransition, EventKind, ExecutionMode, GoalId, GoalRecord,
    GoalRoutingDecision, GoalStatus, GrantId, MessageId, ModelSpec, PlanId, Role, StateScope,
    StepKey, TaskId, TaskState, TaskTransitionTrigger, TenantId, TenantRecord, TenantStatus,
    ToolId, ToolSpec, VerificationId, WorkflowId, DEFAULT_TENANT_ID,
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
    EventItemDto, ExecutionEventsResponse, ExecutionPlanResponse, ExecutionResponse, GoalResponse,
    HealthResponse, InvokeToolRequest, InvokeToolResponse, LeaseResponse, ListAgentsResponse,
    ListApiKeysResponse, ListContextBundlesResponse, ListEffectsResponse, ListGoalsResponse,
    ListPlansResponse, ListTasksResponse, ListTenantsResponse, ListToolsResponse,
    ListVerificationsResponse, ListWorkersResponse, MailboxMessageResponse,
    MetricsSnapshotResponse, ModelMetricsDto, ModelResponse, NackMessageRequest,
    PendingApprovalsResponse, PublishTopicRequest, PublishTopicResponse, PutStateRequest,
    ReceiveMailboxRequest, ReceiveMailboxResponse, RegisterAgentRequest, RegisterModelRequest,
    RegisterToolRequest, ReleaseLeaseRequest, RenewLeaseRequest, ReplayTaskRequest,
    ReplayTaskResponse, ResolveEffectRequest, ResolvedEffectTarget, RouteModelRequest,
    RoutingDecisionResponse, RunGoalRequest, RunVerificationRequest, SearchStateRequest,
    SearchStateResponse, SendMailboxMessageRequest, SetModelHealthRequest,
    SetSupervisionPolicyRequest, SpawnChildTaskRequest, StateConflictRecordDto, StateEntryResponse,
    StateSearchHitDto, StateSummaryDto, StateTxOp, StateTxRequest, StateTxResponse,
    StorageHealthDto, SubmitCheckpointRequest, SubmitDagRequest, SubmitDagResponse,
    SubmitTaskRequest, SubscribeTopicRequest, TaskPriority, TaskResponse, TenantResponse,
    ToolMetricsDto, ToolResponse, TopicSubscriptionDto, TriggerReplanRequest,
    UnsubscribeTopicRequest, UpdateTenantRequest, VerificationResponse, WorkerDto, WorkerStatus,
    WorkflowSummaryResponse,
};
use orbit_state::{
    AcquireLeaseParams, ArtifactStore, CreateApiKeyParams, CreateBarrierParams,
    CreateReplayTaskParams, DagNodeInsertParams, DeleteStateParams, PublishTopicMessageParams,
    ReadStateParams, ReceiveMailboxParams, RecordEventParams, ReleaseLeaseParams, RenewLeaseParams,
    SearchSharedStateParams, SendMailboxMessageParams, SpawnChildParams, StateCallerContext,
    StateError, StateStore, StateTxOperation, StateTxParams, StoredApiKey, StoredBarrier,
    StoredLease, StoredMailboxMessage, StoredModel, StoredStateEntry, SubmitDagParams,
    SubmitTaskParams, SubscribeTopicParams, WriteStateParams,
};
use orbit_worker::SupervisorHandle;
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::path::PathBuf;
use time::OffsetDateTime;
use uuid::Uuid;

mod admin;
mod autonomy;
mod cloud;
mod coord;
mod gatekeeper;
mod gateway;
mod goals;
mod godmode_v2;
mod growth_cms;
mod mcp;
mod ops;
mod receipts;
mod recovery;
mod tasks;
mod worker_cards;
mod workspaces;

pub use admin::*;
pub use autonomy::*;
pub use cloud::*;
pub use coord::*;
pub use gatekeeper::*;
pub use gateway::*;
pub use goals::*;
pub use godmode_v2::*;
pub use growth_cms::*;
pub use mcp::*;
pub use ops::*;
pub use receipts::*;
pub use recovery::*;
pub use tasks::*;
pub use worker_cards::*;
pub use workspaces::*;

/// Shared helper: returns `true` when the caller authenticated using an `orb_wt_` worker task token.
pub(crate) fn is_worker_token_caller(headers: &HeaderMap) -> bool {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    let task_tok = headers
        .get("x-orbit-task-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    bearer.starts_with(orbit_core::WORKER_TASK_TOKEN_PREFIX)
        || task_tok.starts_with(orbit_core::WORKER_TASK_TOKEN_PREFIX)
}

/// Shared helper: parses a UUID-backed [`orbit_core::WorkerCardId`] path parameter.
pub(crate) fn parse_worker_card_id(
    raw: &str,
    rid: Option<Uuid>,
) -> Result<orbit_core::WorkerCardId, ApiError> {
    let u = Uuid::parse_str(raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid card_id '{raw}'"),
            }),
            rid,
        )
    })?;
    Ok(orbit_core::WorkerCardId::from_uuid(u))
}

/// Shared helper: parses a UUID-backed [`TaskId`] path parameter.
pub(crate) fn parse_task_id_param(raw: &str, rid: Option<Uuid>) -> Result<TaskId, ApiError> {
    let u = Uuid::parse_str(raw).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid task_id '{raw}'"),
            }),
            rid,
        )
    })?;
    Ok(TaskId::from_uuid(u))
}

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
    pub draining: Arc<std::sync::atomic::AtomicBool>,
    pub ops: Arc<crate::rate_limit::OpsRuntimeState>,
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
            GatewayError::ActionSignatureSuppressed {
                tool: _,
                signature: _,
                message,
            } => ApiError {
                status: StatusCode::CONFLICT,
                body: ApiErrorResponse::new(
                    "ACTION_SIGNATURE_SUPPRESSED",
                    message,
                    false,
                    request_id,
                ),
            },
            GatewayError::ToolDescriptionPoisoned { tool, rules } => ApiError {
                status: StatusCode::FORBIDDEN,
                body: ApiErrorResponse::new(
                    "TOOL_DESCRIPTION_POISONED",
                    format!(
                        "Tool '{tool}' quarantined due to poisoned description/schema (rules: {})",
                        rules.join(", ")
                    ),
                    false,
                    request_id,
                ),
            },
            GatewayError::ProvenancePolicyViolation {
                tool,
                json_path,
                value_ref,
                violated_policy,
            } => ApiError {
                status: StatusCode::FORBIDDEN,
                body: ApiErrorResponse::new(
                    "PROVENANCE_POLICY_VIOLATION",
                    format!(
                        "CaMeL provenance blocked tool '{tool}' at {json_path} for '{value_ref}': {violated_policy}"
                    ),
                    false,
                    request_id,
                ),
            },
            GatewayError::AllProvidersCoolingDown { retry_after_secs } => {
                Self::providers_cooling_down(retry_after_secs, request_id)
            }
            GatewayError::Configuration { status, body } => {
                let mut err_body = ApiErrorResponse::new(
                    body.error.code.clone(),
                    body.error.message.clone(),
                    false,
                    request_id,
                );
                err_body.details = serde_json::to_value(&*body).ok();
                ApiError {
                    status: StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN),
                    body: err_body,
                }
            }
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
                    | CoreError::ParameterBindingViolation { .. }
                    | CoreError::ToolNotDisclosed { .. }
                    | CoreError::StateAccessDenied { .. }
                    | CoreError::SilentDowngradeForbidden { .. }
                    | CoreError::PlanCapabilityEscalation { .. }
                    | CoreError::PermissionDenied { .. }
                    | CoreError::TenantAccessDenied { .. }
                    | CoreError::TenantSuspended { .. }
                    | CoreError::LicenseInvalid { .. }
                    | CoreError::LicenseRevoked { .. }
                    | CoreError::LicenseClockRollback { .. }
                    | CoreError::LicenseBindingMismatch { .. }
                    | CoreError::LicenseVersionExceeded { .. }
                    | CoreError::LicenseExpired { .. }
                    | CoreError::ProjectScopeMismatch { .. }
                    | CoreError::WorkspaceEnforcementRequired { .. }
                    | CoreError::WorkspaceBypassDetected { .. }
                    | CoreError::TaskQuarantined { .. }
                    | CoreError::SigningKeyRevoked { .. } => StatusCode::FORBIDDEN,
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
                    | CoreError::PlanInvalidState { .. }
                    | CoreError::ProviderKeyNameConflict { .. }
                    | CoreError::ProjectSlugConflict { .. }
                    | CoreError::ProjectHasActiveTasks { .. }
                    | CoreError::WorkspaceConflicted { .. }
                    | CoreError::RecoveryIrreversibleBlocked { .. }
                    | CoreError::RecoveryDependencyConflict { .. }
                    | CoreError::ReplayWorkspaceBaseMismatch { .. }
                    | CoreError::WorkerCardDigestMismatch { .. }
                    | CoreError::AutonomyBaselineInsufficient { .. }
                    | CoreError::ScheduleCardDigestDrifted { .. } => StatusCode::CONFLICT,
                    CoreError::BudgetReservationNotFound { .. }
                    | CoreError::ToolNotFound { .. }
                    | CoreError::BarrierNotFound { .. }
                    | CoreError::StateNotFound { .. }
                    | CoreError::WorkerCardNotFound { .. }
                    | CoreError::LeaseNotFound { .. }
                    | CoreError::MessageNotFound { .. }
                    | CoreError::ModelNotFound { .. }
                    | CoreError::PlanNotFound { .. }
                    | CoreError::VerificationNotFound { .. }
                    | CoreError::TenantNotFound { .. }
                    | CoreError::ProviderKeyNotFound { .. }
                    | CoreError::ProjectNotFound { .. }
                    | CoreError::WorkspaceNotFound { .. }
                    | CoreError::ReceiptNotFound { .. }
                    | CoreError::SigningKeyNotFound { .. }
                    | CoreError::RecoverySnapshotMissing { .. }
                    | CoreError::ScheduleNotFound { .. } => StatusCode::NOT_FOUND,
                    CoreError::WorkerCardInvalid { .. } => StatusCode::BAD_REQUEST,
                    CoreError::WorkerCardRevoked { .. }
                    | CoreError::WorkerCardPolicyViolation { .. }
                    | CoreError::WorkerSelfAttestationForbidden { .. }
                    | CoreError::VerifierSameFamilyForbidden { .. }
                    | CoreError::GatekeeperDenied { .. }
                    | CoreError::GatekeeperApprovalRequired { .. }
                    | CoreError::ReleaseTokenInvalid { .. }
                    | CoreError::ReleaseTokenExpired
                    | CoreError::ReleaseTokenAlreadyConsumed
                    | CoreError::ReleaseTokenScopeMismatch { .. }
                    | CoreError::AutonomyHardCapViolation { .. }
                    | CoreError::AutonomyPromotionIneligible { .. }
                    | CoreError::AutonomyHumanApprovalRequired { .. }
                    | CoreError::ScheduleTrustTierInsufficient { .. } => StatusCode::FORBIDDEN,
                    CoreError::BudgetExceeded { .. }
                    | CoreError::PlanBudgetExceeded { .. }
                    | CoreError::LicenseTierRequired { .. }
                    | CoreError::TenantCreditsExhausted { .. }
                    | CoreError::ProjectBudgetExhausted { .. } => StatusCode::PAYMENT_REQUIRED,
                    CoreError::RateLimited { .. }
                    | CoreError::Backpressure { .. }
                    | CoreError::VelocityWatchdogTripped { .. }
                    | CoreError::MailboxRateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
                    CoreError::TransientStore { .. }
                    | CoreError::SandboxUnavailable { .. }
                    | CoreError::VaultMasterKeyMissing => StatusCode::SERVICE_UNAVAILABLE,
                    CoreError::AllProvidersExhausted { .. }
                    | CoreError::ReceiptSigningFailed { .. } => StatusCode::BAD_GATEWAY,
                    CoreError::ToolTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
                    CoreError::EpochOverflow { .. }
                    | CoreError::BudgetOverflow { .. }
                    | CoreError::NoEligibleModel { .. }
                    | CoreError::SandboxPolicyViolation { .. }
                    | CoreError::SandboxQuotaExceeded { .. }
                    | CoreError::SandboxExecutionFailed { .. }
                    | CoreError::MutatingToolNotAllowedInBatch { .. }
                    | CoreError::InvalidToolBatch { .. }
                    | CoreError::QuarantineSchemaViolation { .. }
                    | CoreError::PiiPolicyBlocked { .. } => StatusCode::UNPROCESSABLE_ENTITY,
                    CoreError::InvalidInput { ref reason }
                        if reason.starts_with("SANDBOX_KILL_SWITCH_ACTIVE") =>
                    {
                        return Self {
                            status: StatusCode::SERVICE_UNAVAILABLE,
                            body: ApiErrorResponse::new(
                                "SANDBOX_KILL_SWITCH_ACTIVE",
                                reason.clone(),
                                true,
                                request_id,
                            ),
                        };
                    }
                    CoreError::InvalidInput { .. }
                    | CoreError::ProviderKeyLimitReached { .. }
                    | CoreError::WorkspacePathInvalid { .. }
                    | CoreError::ReceiptVerificationFailed { .. }
                    | CoreError::SagaCompensatorMissing { .. } => StatusCode::BAD_REQUEST,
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

impl ApiError {
    fn providers_cooling_down(retry_after_secs: u64, request_id: Option<Uuid>) -> Self {
        let mut body = ApiErrorResponse::new(
            "PROVIDERS_COOLING_DOWN",
            format!("all eligible providers are cooling down; retry after {retry_after_secs}s"),
            true,
            request_id,
        );
        body.details = Some(serde_json::json!({ "retry_after_secs": retry_after_secs }));
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self
            .body
            .details
            .as_ref()
            .and_then(|d| d.get("error"))
            .and_then(|e| e.get("type"))
            .and_then(|t| t.as_str())
            == Some("orbit_configuration_error")
        {
            if let Some(cfg_json) = self.body.details {
                return (self.status, Json(cfg_json)).into_response();
            }
        }
        let retry_after = (self.body.code == "PROVIDERS_COOLING_DOWN")
            .then(|| {
                self.body
                    .details
                    .as_ref()
                    .and_then(|d| d.get("retry_after_secs"))
                    .and_then(|v| v.as_u64())
            })
            .flatten();
        let mut resp = (self.status, Json(self.body)).into_response();
        if let Some(secs) = retry_after {
            if let Ok(val) = axum::http::HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut()
                    .insert(axum::http::header::RETRY_AFTER, val);
            }
        }
        resp
    }
}

pub(super) fn req_id(headers: &HeaderMap) -> Option<Uuid> {
    headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
}

pub(super) fn agent_to_dto_with_card(
    spec: AgentSpec,
    card: Option<AgentRoleCard>,
) -> AgentResponse {
    let card = card.unwrap_or_default();
    AgentResponse {
        agent_id: spec.agent_id,
        version: spec.version,
        name: spec.name,
        runtime: spec.runtime,
        entrypoint: spec.entrypoint,
        checkpoint_schema_version: spec.checkpoint_schema_version,
        status: spec.status,
        created_at: spec.created_at,
        description: card.description,
        skills: card.skills,
        input_schema: card.input_schema,
        output_schema: card.output_schema,
    }
}

pub(super) fn priority_from_str(s: &str) -> TaskPriority {
    match s {
        "low" => TaskPriority::Low,
        "high" => TaskPriority::High,
        "critical" => TaskPriority::Critical,
        _ => TaskPriority::Normal,
    }
}

pub(super) fn priority_to_str(p: TaskPriority) -> &'static str {
    match p {
        TaskPriority::Low => "low",
        TaskPriority::Normal => "normal",
        TaskPriority::High => "high",
        TaskPriority::Critical => "critical",
    }
}

pub(super) fn stored_task_to_dto(t: orbit_state::StoredTask) -> TaskResponse {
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
        auto_steer_topics: t.auto_steer_topics,
        parent_task_id: t.parent_task_id,
        dag_node_key: t.dag_node_key,
        supervision_restarts: t.supervision_restarts,
        created_at: t.record.created_at,
        updated_at: t.record.updated_at,
    }
}

pub(super) fn barrier_to_dto(b: StoredBarrier) -> BarrierResponse {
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

static OCI_SANDBOX_AVAILABLE: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();

pub(super) async fn cached_oci_sandbox_available() -> bool {
    *OCI_SANDBOX_AVAILABLE
        .get_or_init(|| async {
            orbit_sandbox::OciContainerExecutor::default()
                .is_available()
                .await
        })
        .await
}

pub(super) async fn record_system_tenant_event(
    state: &AppState,
    tenant_id: &TenantId,
    kind: EventKind,
    detail: serde_json::Value,
    now: OffsetDateTime,
) {
    let system_wf = WorkflowId::from_uuid(Uuid::nil());
    if let Err(e) = state
        .store
        .ensure_workflow(system_wf, &BudgetLimits::default(), now)
        .await
    {
        tracing::warn!(error = %e, tenant = %tenant_id, "failed to ensure system audit workflow");
    }
    if let Err(e) = state
        .store
        .record_tenant_event(
            tenant_id,
            RecordEventParams {
                ts: now,
                workflow_id: system_wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind,
                detail,
            },
        )
        .await
    {
        tracing::warn!(error = %e, tenant = %tenant_id, "failed to record system tenant audit event");
    }
}

pub(super) fn caller_action(
    principal: &AuthPrincipal,
    non_worker_action: AuthAction,
) -> AuthAction {
    if principal.roles.contains(&Role::Worker) {
        AuthAction::WorkerSyscall
    } else {
        non_worker_action
    }
}

pub(super) fn enforce_resource_tenant_owner(
    state: &AppState,
    principal: &AuthPrincipal,
    owner: Option<TenantId>,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    match owner {
        Some(owner_tenant) if owner_tenant != principal.tenant_id => Err(ApiError::from_state(
            StateError::Core(CoreError::TenantAccessDenied {
                principal_tenant: principal.tenant_id.to_string(),
                target_tenant: owner_tenant.to_string(),
            }),
            rid,
        )),
        Some(_) => Ok(()),
        None if state.auth_config.mode == crate::auth::AuthMode::Local => Ok(()),
        None => Err(ApiError::from_state(
            StateError::Core(CoreError::TenantAccessDenied {
                principal_tenant: principal.tenant_id.to_string(),
                target_tenant: "unknown".to_string(),
            }),
            rid,
        )),
    }
}

pub(super) async fn require_task_access(
    state: &AppState,
    principal: &AuthPrincipal,
    task_id: TaskId,
    action: AuthAction,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    authorize_action(principal, &principal.tenant_id, action)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let owner = state
        .store
        .get_task_tenant(task_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(state, principal, owner, rid)
}

pub(super) async fn require_workflow_access(
    state: &AppState,
    principal: &AuthPrincipal,
    workflow_id: WorkflowId,
    action: AuthAction,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    authorize_action(principal, &principal.tenant_id, action)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let owner = state
        .store
        .get_workflow_tenant(workflow_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(state, principal, owner, rid)
}

/// Checks tenant access for create-or-attach workflow routes (e.g. `POST /v1/tasks`):
/// rejects if the workflow already exists under another tenant, and permits `None`
/// so a brand-new caller-supplied `workflow_id` can be created and assigned immediately.
pub(super) async fn require_workflow_access_or_new(
    state: &AppState,
    principal: &AuthPrincipal,
    workflow_id: WorkflowId,
    action: AuthAction,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    authorize_action(principal, &principal.tenant_id, action)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    if let Some(owner) = state
        .store
        .get_workflow_tenant(workflow_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?
    {
        enforce_resource_tenant_owner(state, principal, Some(owner), rid)?;
    }
    Ok(())
}

pub(super) async fn require_plan_access(
    state: &AppState,
    principal: &AuthPrincipal,
    plan_id: PlanId,
    action: AuthAction,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    authorize_action(principal, &principal.tenant_id, action)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let owner = state
        .store
        .get_plan_tenant(plan_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(state, principal, owner, rid)
}

pub(super) async fn require_tool_access(
    state: &AppState,
    principal: &AuthPrincipal,
    tool_id: ToolId,
    action: AuthAction,
    rid: Option<Uuid>,
) -> Result<(), ApiError> {
    authorize_action(principal, &principal.tenant_id, action)
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))?;
    let owner = state
        .store
        .get_tool_tenant(tool_id)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    enforce_resource_tenant_owner(state, principal, owner, rid)
}

/// `GET /v1/health/live` — Fast zero-DB liveness probe (`200 OK`).
pub async fn health_live() -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::OK, Json(serde_json::json!({"status": "alive"})))
}

/// `GET /v1/health/ready` — Readiness probe (`503` while draining or storage unhealthy; `200` when ready).
pub async fn health_ready(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    if state.draining.load(std::sync::atomic::Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "draining"})),
        );
    }
    let storage = state.store.check_health(state.artifacts.as_ref()).await;
    if storage.status == "unhealthy" {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "unhealthy"})),
        );
    }
    (StatusCode::OK, Json(serde_json::json!({"status": "ready"})))
}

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
        oci_sandbox_available: Some(cached_oci_sandbox_available().await),
        auth_mode: Some(state.auth_config.mode.as_str().to_string()),
        ui_enabled: Some(state.ui_dir.is_some()),
        configured_providers,
        license: Some({
            let lic = state
                .ops
                .license_status
                .read()
                .expect("license_status lock poisoned");
            orbit_protocol::LicenseStatusDto {
                tier: lic.tier.as_str().to_string(),
                valid: lic.valid,
                license_id: lic.license_id.clone(),
                subject: lic.subject.clone(),
                expires_at: lic.expires_at.and_then(|dt| {
                    dt.format(&time::format_description::well_known::Rfc3339)
                        .ok()
                }),
                in_grace_period: lic.in_grace_period,
                detail: lic.detail.clone(),
                max_tenants: lic.max_tenants,
                max_concurrent_tasks: lic.max_concurrent_tasks,
                features: lic.features.clone(),
            }
        }),
    };

    (http_status, Json(resp))
}

pub(super) async fn enforce_runtime_license(
    state: &AppState,
    rid: Option<Uuid>,
) -> Result<orbit_core::LicenseStatus, ApiError> {
    state
        .ops
        .verify_and_enforce_license(state.store.as_ref())
        .await
        .map_err(|e| ApiError::from_state(StateError::Core(e), rid))
}

pub(super) async fn enforce_and_debit_credits(
    state: &AppState,
    tenant_id: &orbit_core::TenantId,
    op: orbit_core::MeteredOperation,
    description: &str,
    rid: Option<Uuid>,
) -> Result<orbit_state::CreditDebitResult, ApiError> {
    let cost = state.ops.credit_pricing_snapshot().cost_for(op);
    let now = state.ops.clock.now();
    let res = state
        .store
        .debit_tenant_credits_atomic(tenant_id, cost, description, now)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if let orbit_core::CreditAccessOutcome::AllowedInGrace {
        grace_ends_at,
        started_now: true,
    } = res.outcome
    {
        let _ = state
            .store
            .record_event(orbit_state::RecordEventParams {
                workflow_id: orbit_core::WorkflowId::from_uuid(Uuid::nil()),
                task_id: None,
                attempt_epoch: None,
                execution_mode: orbit_core::ExecutionMode::Live,
                kind: orbit_core::EventKind::TenantCreditsGraceEntered,
                detail: serde_json::json!({
                    "tenant_id": tenant_id.as_str(),
                    "balance_nano_usd": res.account.balance_nano_usd,
                    "grace_ends_at": grace_ends_at.format(&time::format_description::well_known::Rfc3339).unwrap_or_else(|_| grace_ends_at.to_string()),
                }),
                ts: now,
            })
            .await;
    }
    Ok(res)
}

pub(super) fn apply_credit_headers_to_map(
    headers: &mut HeaderMap,
    debit: &orbit_state::CreditDebitResult,
) {
    if !debit.account.enforced {
        return;
    }
    if let Ok(val) = axum::http::HeaderValue::from_str(&debit.account.balance_nano_usd.to_string())
    {
        headers.insert("x-orbit-credits-remaining-nano-usd", val);
    }
    if matches!(
        debit.outcome,
        orbit_core::CreditAccessOutcome::AllowedInGrace { .. }
    ) {
        headers.insert(
            "x-orbit-credits-grace",
            axum::http::HeaderValue::from_static("true"),
        );
    }
}

pub(super) fn apply_credit_headers_to_response(
    mut resp: Response,
    debit: &orbit_state::CreditDebitResult,
) -> Response {
    apply_credit_headers_to_map(resp.headers_mut(), debit);
    resp
}

pub(super) fn effect_to_response(e: orbit_core::EffectRecord) -> EffectResponse {
    EffectResponse {
        effect_id: e.effect_id,
        task_id: e.task_id,
        attempt_epoch: e.attempt_epoch,
        status: e.status,
        idempotency_key: e.idempotency_key,
        receipt_ref: e.receipt_ref,
        updated_at: e.updated_at,
    }
}

pub(super) fn extract_epoch_header(
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<AttemptEpoch, ApiError> {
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

pub(super) fn extract_task_header(
    headers: &HeaderMap,
    rid: Option<Uuid>,
) -> Result<TaskId, ApiError> {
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

pub(super) fn extract_optional_task_caller(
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

pub(super) fn extract_required_task_caller(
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

pub(super) async fn ensure_task_in_tenant(
    state: &AppState,
    principal: &AuthPrincipal,
    raw_task_id: &str,
    rid: Option<Uuid>,
) -> Result<TaskId, ApiError> {
    let uuid = Uuid::parse_str(raw_task_id).map_err(|_| {
        ApiError::from_state(
            StateError::Core(CoreError::InvalidIdentifier {
                reason: format!("invalid task_id '{raw_task_id}'"),
            }),
            rid,
        )
    })?;
    let tid = TaskId::from_uuid(uuid);
    let owner_tenant = state
        .store
        .get_task_tenant(tid)
        .await
        .map_err(|e| ApiError::from_state(e, rid))?;
    if owner_tenant.as_ref() != Some(&principal.tenant_id) {
        return Err(ApiError::from_state(
            StateError::NotFound(format!("task {raw_task_id}")),
            rid,
        ));
    }
    Ok(tid)
}

// ── Phase 6 Step 6.3: Dashboard Summary, Pending Approvals, SSE & SPA Hosting ─

pub(super) fn event_to_dto(ev: orbit_core::EventRecord) -> EventItemDto {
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

pub(super) fn content_type_for_path(path: &std::path::Path) -> &'static str {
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

    static CANON_UI_ROOT: std::sync::OnceLock<(std::path::PathBuf, std::path::PathBuf)> =
        std::sync::OnceLock::new();
    let canon_root = if let Some((orig, canon)) = CANON_UI_ROOT.get() {
        if orig == ui_root {
            canon.clone()
        } else {
            let Ok(c) = std::fs::canonicalize(ui_root) else {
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
            c
        }
    } else {
        let Ok(c) = std::fs::canonicalize(ui_root) else {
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
        let _ = CANON_UI_ROOT.set((ui_root.clone(), c.clone()));
        c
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
