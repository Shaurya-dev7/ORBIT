//! Thin HTTP/JSON client for `orbit` CLI over `/v1/...` (never touches SQLite directly).

use orbit_core::{ContentDigest, EffectResolutionSource, ExecutionMode, PayloadRef};
use orbit_protocol::{
    ApiErrorResponse, ApiKeyDto, ApproveToolPinRequest, AuditExportResponse, CancelTaskRequest,
    CheckpointDto, CreateApiKeyRequest, CreateApiKeyResponse, CreatePlanRequest,
    CreateTenantRequest, EffectResponse, ExecutionEventsResponse, ExecutionPlanResponse,
    ExecutionResponse, HealthResponse, LeaseResponse, ListAgentsResponse, ListApiKeysResponse,
    ListContextBundlesResponse, ListEffectsResponse, ListModelsResponse, ListPlansResponse,
    ListTasksResponse, ListTenantsResponse, ListToolsResponse, ListVerificationsResponse,
    ListWorkersResponse, MailboxMessageResponse, MetricsSnapshotResponse, ModelHealthStatus,
    ModelResponse, ReplayTaskRequest, ReplayTaskResponse, ResolveEffectRequest,
    ResolvedEffectTarget, SetModelHealthRequest, StateEntryResponse, StateSummaryDto, TaskResponse,
    TenantResponse, ToolResponse, WorkflowSummaryResponse,
};
use reqwest::Method;
use uuid::Uuid;

fn pct_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug)]
pub struct CliApiError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub request_id: Option<Uuid>,
}

impl std::fmt::Display for CliApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] {} (retryable={}, request_id={:?})",
            self.code, self.message, self.retryable, self.request_id
        )
    }
}

impl std::error::Error for CliApiError {}

pub struct OrbitHttpClient {
    base_url: String,
    api_key: Option<String>,
    client: reqwest::Client,
}

impl OrbitHttpClient {
    pub fn new(base_url: String, api_key: Option<String>) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            client: reqwest::Client::new(),
        }
    }

    async fn request_json<B: serde::Serialize, R: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> anyhow::Result<R> {
        let url = format!("{}{path}", self.base_url);
        let mut req = self.client.request(method, &url);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        if let Some(b) = body {
            req = req.json(b);
        }

        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            if let Ok(api_err) = serde_json::from_str::<ApiErrorResponse>(&text) {
                return Err(CliApiError {
                    code: api_err.code,
                    message: api_err.message,
                    retryable: api_err.retryable,
                    request_id: api_err.request_id,
                }
                .into());
            }
            return Err(CliApiError {
                code: format!("HTTP_{}", status.as_u16()),
                message: text,
                retryable: status.is_server_error() || status.as_u16() == 429,
                request_id: None,
            }
            .into());
        }
        Ok(serde_json::from_str(&text)?)
    }

    pub async fn health(&self) -> anyhow::Result<HealthResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/health", None)
            .await
    }

    pub async fn get_workflow(&self, workflow_id: Uuid) -> anyhow::Result<WorkflowSummaryResponse> {
        self.request_json::<(), _>(Method::GET, &format!("/v1/workflows/{workflow_id}"), None)
            .await
    }

    pub async fn list_agents(&self) -> anyhow::Result<ListAgentsResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/agents", None)
            .await
    }

    pub async fn list_tasks(&self, status: Option<&str>) -> anyhow::Result<ListTasksResponse> {
        let path = match status {
            Some(s) => format!("/v1/tasks?status={s}"),
            None => "/v1/tasks".to_string(),
        };
        self.request_json::<(), _>(Method::GET, &path, None).await
    }

    pub async fn get_execution(&self, task_id: Uuid) -> anyhow::Result<ExecutionResponse> {
        self.request_json::<(), _>(Method::GET, &format!("/v1/executions/{task_id}"), None)
            .await
    }

    pub async fn get_task(&self, task_id: Uuid) -> anyhow::Result<TaskResponse> {
        self.request_json::<(), _>(Method::GET, &format!("/v1/tasks/{task_id}"), None)
            .await
    }

    pub async fn replay_execution(
        &self,
        execution_id: Uuid,
        mode: ExecutionMode,
        fork_after_step: Option<String>,
    ) -> anyhow::Result<ReplayTaskResponse> {
        let req = ReplayTaskRequest {
            mode,
            fork_after_step,
            input_override: None,
        };
        self.request_json(
            Method::POST,
            &format!("/v1/executions/{execution_id}/replay"),
            Some(&req),
        )
        .await
    }

    pub async fn get_events(&self, task_id: Uuid) -> anyhow::Result<ExecutionEventsResponse> {
        self.request_json::<(), _>(
            Method::GET,
            &format!("/v1/executions/{task_id}/events"),
            None,
        )
        .await
    }

    pub async fn get_checkpoints(&self, task_id: Uuid) -> anyhow::Result<Vec<CheckpointDto>> {
        self.request_json::<(), _>(
            Method::GET,
            &format!("/v1/executions/{task_id}/checkpoints"),
            None,
        )
        .await
    }

    pub async fn get_effects(&self, task_id: Uuid) -> anyhow::Result<ListEffectsResponse> {
        self.request_json::<(), _>(
            Method::GET,
            &format!("/v1/executions/{task_id}/effects"),
            None,
        )
        .await
    }

    pub async fn list_tools(&self) -> anyhow::Result<ListToolsResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/tools", None)
            .await
    }

    pub async fn get_metrics(&self) -> anyhow::Result<MetricsSnapshotResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/metrics", None)
            .await
    }

    pub async fn list_workers(&self) -> anyhow::Result<ListWorkersResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/workers", None)
            .await
    }

    pub async fn drain_worker(
        &self,
        worker_id: Uuid,
        draining: bool,
    ) -> anyhow::Result<orbit_protocol::WorkerDto> {
        let req = orbit_protocol::DrainWorkerRequest { draining };
        self.request_json(
            Method::POST,
            &format!("/v1/workers/{worker_id}/drain"),
            Some(&req),
        )
        .await
    }

    pub async fn approve_tool_pin(
        &self,
        tool_id: Uuid,
        digest: ContentDigest,
    ) -> anyhow::Result<ToolResponse> {
        let req = ApproveToolPinRequest {
            pinned_definition_digest: digest,
        };
        self.request_json(
            Method::POST,
            &format!("/v1/tools/{tool_id}/approve-pin"),
            Some(&req),
        )
        .await
    }

    pub async fn resolve_effect(
        &self,
        effect_id: Uuid,
        outcome: ResolvedEffectTarget,
        actor: String,
        note: String,
    ) -> anyhow::Result<EffectResponse> {
        let req = ResolveEffectRequest {
            source: EffectResolutionSource::HumanApproval { actor, note },
            resolved_status: outcome,
            receipt_ref: Some(PayloadRef::Inline {
                media_type: "application/json".to_string(),
                body: "{}".to_string(),
            }),
        };
        self.request_json(
            Method::POST,
            &format!("/v1/effects/{effect_id}/resolve"),
            Some(&req),
        )
        .await
    }

    pub async fn cancel_task(
        &self,
        task_id: Uuid,
        reason: String,
        force: bool,
    ) -> anyhow::Result<TaskResponse> {
        let req = CancelTaskRequest { reason, force };
        self.request_json(
            Method::POST,
            &format!("/v1/tasks/{task_id}/cancel"),
            Some(&req),
        )
        .await
    }

    pub async fn list_state(
        &self,
        scope: Option<&str>,
        scope_id: Option<&str>,
    ) -> anyhow::Result<Vec<StateSummaryDto>> {
        let mut qs = Vec::new();
        if let Some(s) = scope {
            qs.push(format!("scope_kind={}", pct_encode(s)));
        }
        if let Some(id) = scope_id {
            qs.push(format!("scope_id={}", pct_encode(id)));
        }
        let path = if qs.is_empty() {
            "/v1/state".to_string()
        } else {
            format!("/v1/state?{}", qs.join("&"))
        };
        self.request_json::<(), _>(Method::GET, &path, None).await
    }

    pub async fn get_state(
        &self,
        scope: &str,
        scope_id: &str,
        key: &str,
    ) -> anyhow::Result<StateEntryResponse> {
        self.request_json::<(), _>(
            Method::GET,
            &format!(
                "/v1/state/{}/{}/{}",
                pct_encode(scope),
                pct_encode(scope_id),
                pct_encode(key)
            ),
            None,
        )
        .await
    }

    pub async fn search_state(
        &self,
        req: &orbit_protocol::SearchStateRequest,
    ) -> anyhow::Result<orbit_protocol::SearchStateResponse> {
        self.request_json(Method::POST, "/v1/state/search", Some(req))
            .await
    }

    pub async fn list_leases(&self) -> anyhow::Result<Vec<LeaseResponse>> {
        self.request_json::<(), _>(Method::GET, "/v1/leases", None)
            .await
    }

    pub async fn list_dlq(
        &self,
        workflow_id: Option<Uuid>,
        mailbox_id: Option<&str>,
    ) -> anyhow::Result<Vec<MailboxMessageResponse>> {
        let mut qs = Vec::new();
        if let Some(wf) = workflow_id {
            qs.push(format!("workflow_id={wf}"));
        }
        if let Some(mb) = mailbox_id {
            qs.push(format!("mailbox_id={mb}"));
        }
        let path = if qs.is_empty() {
            "/v1/dlq".to_string()
        } else {
            format!("/v1/dlq?{}", qs.join("&"))
        };
        self.request_json::<(), _>(Method::GET, &path, None).await
    }

    pub async fn list_models(&self) -> anyhow::Result<ListModelsResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/models", None)
            .await
    }

    pub async fn list_providers(&self) -> anyhow::Result<orbit_protocol::ListProvidersResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/providers", None)
            .await
    }

    pub async fn register_provider(
        &self,
        req: &orbit_protocol::RegisterProviderRequest,
    ) -> anyhow::Result<orbit_protocol::ProviderResponse> {
        self.request_json(Method::POST, "/v1/providers", Some(req))
            .await
    }

    pub async fn search_tools(
        &self,
        req: &orbit_protocol::SearchToolsRequest,
    ) -> anyhow::Result<orbit_protocol::SearchToolsResponse> {
        self.request_json(Method::POST, "/v1/tools/search", Some(req))
            .await
    }

    pub async fn set_model_health(
        &self,
        model_id: &str,
        health: ModelHealthStatus,
    ) -> anyhow::Result<ModelResponse> {
        let req = SetModelHealthRequest { health };
        self.request_json(
            Method::POST,
            &format!("/v1/models/{}/health", pct_encode(model_id)),
            Some(&req),
        )
        .await
    }

    pub async fn create_plan(
        &self,
        req: &CreatePlanRequest,
    ) -> anyhow::Result<ExecutionPlanResponse> {
        self.request_json(Method::POST, "/v1/plans", Some(req))
            .await
    }

    pub async fn list_plans(&self) -> anyhow::Result<ListPlansResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/plans", None)
            .await
    }

    pub async fn get_plan(&self, plan_id: &str) -> anyhow::Result<ExecutionPlanResponse> {
        self.request_json::<(), _>(Method::GET, &format!("/v1/plans/{plan_id}"), None)
            .await
    }

    pub async fn approve_plan(&self, plan_id: &str) -> anyhow::Result<ExecutionPlanResponse> {
        self.request_json::<(), _>(Method::POST, &format!("/v1/plans/{plan_id}/approve"), None)
            .await
    }

    pub async fn list_context_bundles(
        &self,
        workflow_id: &str,
    ) -> anyhow::Result<ListContextBundlesResponse> {
        self.request_json::<(), _>(
            Method::GET,
            &format!("/v1/workflows/{workflow_id}/context-bundles"),
            None,
        )
        .await
    }

    pub async fn list_verifications(
        &self,
        workflow_id: &str,
    ) -> anyhow::Result<ListVerificationsResponse> {
        self.request_json::<(), _>(
            Method::GET,
            &format!("/v1/workflows/{workflow_id}/verifications"),
            None,
        )
        .await
    }

    pub async fn create_tenant(&self, req: &CreateTenantRequest) -> anyhow::Result<TenantResponse> {
        self.request_json(Method::POST, "/v1/tenants", Some(req))
            .await
    }

    pub async fn list_tenants(&self) -> anyhow::Result<ListTenantsResponse> {
        self.request_json::<(), _>(Method::GET, "/v1/tenants", None)
            .await
    }

    pub async fn create_api_key(
        &self,
        req: &CreateApiKeyRequest,
    ) -> anyhow::Result<CreateApiKeyResponse> {
        self.request_json(Method::POST, "/v1/auth/keys", Some(req))
            .await
    }

    pub async fn list_api_keys(
        &self,
        tenant_id: Option<&str>,
    ) -> anyhow::Result<ListApiKeysResponse> {
        let path = match tenant_id {
            Some(tid) => format!("/v1/auth/keys?tenant_id={}", pct_encode(tid)),
            None => "/v1/auth/keys".to_string(),
        };
        self.request_json::<(), _>(Method::GET, &path, None).await
    }

    pub async fn revoke_api_key(&self, key_id: Uuid) -> anyhow::Result<ApiKeyDto> {
        self.request_json::<(), _>(Method::DELETE, &format!("/v1/auth/keys/{key_id}"), None)
            .await
    }

    pub async fn export_audit(
        &self,
        since: Option<&str>,
        limit: Option<u32>,
    ) -> anyhow::Result<AuditExportResponse> {
        let mut params = Vec::new();
        if let Some(s) = since {
            params.push(format!("since={}", pct_encode(s)));
        }
        if let Some(l) = limit {
            params.push(format!("limit={l}"));
        }
        let path = if params.is_empty() {
            "/v1/audit/export".to_string()
        } else {
            format!("/v1/audit/export?{}", params.join("&"))
        };
        self.request_json::<(), _>(Method::GET, &path, None).await
    }

    pub async fn steer_task(
        &self,
        task_id: Uuid,
        message: &str,
    ) -> anyhow::Result<orbit_protocol::SteeringDirectiveDto> {
        let body = orbit_protocol::SteerTaskRequest {
            message: message.to_string(),
            priority: None,
            persistent: false,
        };
        self.request_json(
            Method::POST,
            &format!("/v1/tasks/{task_id}/steer"),
            Some(&body),
        )
        .await
    }

    pub async fn list_steering(
        &self,
        task_id: Uuid,
    ) -> anyhow::Result<orbit_protocol::ListSteeringResponse> {
        self.request_json::<(), _>(Method::GET, &format!("/v1/tasks/{task_id}/steering"), None)
            .await
    }

    pub async fn run_goal(
        &self,
        req: &orbit_protocol::RunGoalRequest,
    ) -> anyhow::Result<orbit_protocol::GoalResponse> {
        self.request_json(Method::POST, "/v1/goals", Some(req))
            .await
    }

    pub async fn list_goals(
        &self,
        limit: Option<u32>,
    ) -> anyhow::Result<orbit_protocol::ListGoalsResponse> {
        let path = match limit {
            Some(l) => format!("/v1/goals?limit={l}"),
            None => "/v1/goals".to_string(),
        };
        self.request_json::<(), _>(Method::GET, &path, None).await
    }

    pub async fn get_goal(&self, goal_id: Uuid) -> anyhow::Result<orbit_protocol::GoalResponse> {
        self.request_json::<(), _>(Method::GET, &format!("/v1/goals/{goal_id}"), None)
            .await
    }
}
