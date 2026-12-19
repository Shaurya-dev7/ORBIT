"""Thin synchronous and asynchronous HTTP/JSON clients over ORBIT `/v1/...`."""

from __future__ import annotations

import os
from datetime import datetime
from typing import Any
from uuid import UUID

import httpx

from orbit_sdk.errors import OrbitError, error_from_api
from orbit_sdk.models import (
    AgentResponse,
    ApiErrorResponse,
    ArtifactSliceResponse,
    BarrierResponse,
    BudgetLimits,
    CancelTaskRequest,
    CapabilityGrantDto,
    CheckpointDto,
    ContextBundle,
    ContextBundleResponse,
    DagFailurePolicy,
    DagNodeSpec,
    EffectResponse,
    ExecutionEventsResponse,
    ExecutionMode,
    ExecutionPlanResponse,
    ExecutionResponse,
    HealthResponse,
    LeaseResponse,
    ListAgentsResponse,
    ListContextBundlesResponse,
    ListPlansResponse,
    ListProvidersResponse,
    ListToolsResponse,
    ListVerificationsResponse,
    ListWorkersResponse,
    MailboxMessageResponse,
    MetricsSnapshotResponse,
    ModelCapability,
    ModelCostTier,
    ModelHealthStatus,
    ModelResponse,
    PayloadRef,
    ProviderProtocol,
    ProviderResponse,
    RegisterAgentRequest,
    RegisterToolRequest,
    ReplayTaskRequest,
    ReplayTaskResponse,
    ResolvedEffectTarget,
    RoutingDecisionResponse,
    StateConflictRecordDto,
    StateEntryResponse,
    StateScope,
    StateSummaryDto,
    SubmitDagRequest,
    SubmitDagResponse,
    SubmitTaskRequest,
    TaskPriority,
    TaskResponse,
    ToolKind,
    ToolReplayPolicy,
    ToolResponse,
    ToolSideEffectClass,
    ToolTrustLevel,
    TopicSubscriptionDto,
    VerificationResponse,
    WorkflowSummaryResponse,
)


def _raise_for_orbit_error(resp: httpx.Response) -> None:
    if resp.is_success:
        return
    try:
        api_err = ApiErrorResponse.model_validate(resp.json())
    except Exception as exc:
        raise OrbitError(
            code=f"HTTP_{resp.status_code}",
            message=resp.text,
            retryable=resp.status_code >= 500 or resp.status_code == 429,
        ) from exc
    raise error_from_api(api_err)


def _headers(api_key: str | None = None, bearer_token: str | None = None) -> dict[str, str]:
    token = bearer_token or api_key
    if token:
        return {"Authorization": f"Bearer {token}"}
    return {}


def _default_http_timeout(explicit: float | None) -> float:
    if explicit is not None:
        return explicit
    raw = os.environ.get("ORBIT_HTTP_CLIENT_TIMEOUT_SECS", "180.0")
    try:
        return max(1.0, float(raw))
    except ValueError:
        return 180.0


class OrbitClient:
    """Thin synchronous client for ORBIT's `/v1` HTTP/JSON control plane."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:8080",
        api_key: str | None = None,
        bearer_token: str | None = None,
        timeout: float | None = None,
    ) -> None:
        self._timeout = _default_http_timeout(timeout)
        self._client = httpx.Client(
            base_url=base_url.rstrip("/"),
            headers=_headers(api_key=api_key, bearer_token=bearer_token),
            timeout=self._timeout,
        )

    def close(self) -> None:
        self._client.close()

    def __enter__(self) -> OrbitClient:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def health(self) -> HealthResponse:
        resp = self._client.get("/v1/health")
        _raise_for_orbit_error(resp)
        return HealthResponse.model_validate(resp.json())

    def register_agent(
        self,
        *,
        agent_id: UUID,
        version: str,
        name: str,
        runtime: str,
        entrypoint: str,
        capability_ceiling: list[CapabilityGrantDto] | None = None,
        default_budget: BudgetLimits | None = None,
        checkpoint_schema_version: int = 1,
    ) -> AgentResponse:
        req = RegisterAgentRequest(
            agent_id=agent_id,
            version=version,
            name=name,
            runtime=runtime,
            entrypoint=entrypoint,
            capability_ceiling=capability_ceiling or [],
            default_budget=default_budget or BudgetLimits(),
            checkpoint_schema_version=checkpoint_schema_version,
        )
        resp = self._client.post("/v1/agents", json=req.model_dump(mode="json"))
        _raise_for_orbit_error(resp)
        return AgentResponse.model_validate(resp.json())

    def list_agents(self) -> list[AgentResponse]:
        resp = self._client.get("/v1/agents")
        _raise_for_orbit_error(resp)
        return ListAgentsResponse.model_validate(resp.json()).agents

    def get_agent(self, agent_id: UUID) -> list[AgentResponse]:
        resp = self._client.get(f"/v1/agents/{agent_id}")
        _raise_for_orbit_error(resp)
        return ListAgentsResponse.model_validate(resp.json()).agents

    def submit_task(
        self,
        *,
        workflow_id: UUID,
        agent_id: UUID,
        agent_version: str,
        idempotency_key: str,
        input_data: Any,
        priority: TaskPriority = TaskPriority.NORMAL,
        requested_capabilities: list[CapabilityGrantDto] | None = None,
        budget_override: BudgetLimits | None = None,
        deadline_at: datetime | None = None,
        required_tags: list[str] | None = None,
        supervision_policy: dict[str, Any] | None = None,
    ) -> TaskResponse:
        req = SubmitTaskRequest(
            workflow_id=workflow_id,
            agent_id=agent_id,
            agent_version=agent_version,
            idempotency_key=idempotency_key,
            priority=priority,
            input=input_data,
            requested_capabilities=requested_capabilities or [],
            budget_override=budget_override,
            deadline_at=deadline_at,
            required_tags=required_tags or [],
            supervision_policy=supervision_policy,
        )
        resp = self._client.post(
            "/v1/tasks", json=req.model_dump(mode="json", exclude_none=True)
        )
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    def get_task(self, task_id: UUID) -> TaskResponse:
        resp = self._client.get(f"/v1/tasks/{task_id}")
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    def cancel_task(self, task_id: UUID, reason: str, force: bool = False) -> TaskResponse:
        req = CancelTaskRequest(reason=reason, force=force)
        resp = self._client.post(f"/v1/tasks/{task_id}/cancel", json=req.model_dump(mode="json"))
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    def get_execution(self, execution_id: UUID) -> ExecutionResponse:
        resp = self._client.get(f"/v1/executions/{execution_id}")
        _raise_for_orbit_error(resp)
        return ExecutionResponse.model_validate(resp.json())

    def get_events(self, execution_id: UUID) -> ExecutionEventsResponse:
        resp = self._client.get(f"/v1/executions/{execution_id}/events")
        _raise_for_orbit_error(resp)
        return ExecutionEventsResponse.model_validate(resp.json())

    def get_checkpoints(self, execution_id: UUID) -> list[CheckpointDto]:
        resp = self._client.get(f"/v1/executions/{execution_id}/checkpoints")
        _raise_for_orbit_error(resp)
        return [CheckpointDto.model_validate(item) for item in resp.json()]

    def replay_execution(
        self,
        execution_id: UUID,
        *,
        mode: ExecutionMode = ExecutionMode.RECORDED_REPLAY,
        fork_after_step: str | None = None,
        input_override: Any | None = None,
    ) -> ReplayTaskResponse:
        req = ReplayTaskRequest(
            mode=mode,
            fork_after_step=fork_after_step,
            input_override=input_override,
        )
        resp = self._client.post(
            f"/v1/executions/{execution_id}/replay",
            json=req.model_dump(mode="json"),
        )
        _raise_for_orbit_error(resp)
        return ReplayTaskResponse.model_validate(resp.json())

    def resolve_effect(
        self,
        effect_id: UUID,
        *,
        source: dict[str, Any],
        resolved_status: ResolvedEffectTarget,
        receipt_ref: PayloadRef | None = None,
    ) -> EffectResponse:
        payload: dict[str, Any] = {
            "source": source,
            "resolved_status": resolved_status.value,
        }
        if receipt_ref is not None:
            payload["receipt_ref"] = receipt_ref.model_dump(mode="json")
        resp = self._client.post(f"/v1/effects/{effect_id}/resolve", json=payload)
        _raise_for_orbit_error(resp)
        return EffectResponse.model_validate(resp.json())

    def list_workers(self) -> ListWorkersResponse:
        resp = self._client.get("/v1/workers")
        _raise_for_orbit_error(resp)
        return ListWorkersResponse.model_validate(resp.json())

    def get_metrics(self) -> MetricsSnapshotResponse:
        resp = self._client.get("/v1/metrics")
        _raise_for_orbit_error(resp)
        return MetricsSnapshotResponse.model_validate(resp.json())

    def register_tool(
        self,
        *,
        name: str,
        kind: ToolKind,
        input_schema: dict[str, Any],
        trust_level: ToolTrustLevel,
        side_effect_class: ToolSideEffectClass,
        default_replay_policy: ToolReplayPolicy = ToolReplayPolicy.REPLAY,
        description: str = "",
        pinned_definition_digest: str | None = None,
        endpoint_url: str | None = None,
        root_dir: str | None = None,
        timeout_ms: int = 10_000,
        tool_id: UUID | None = None,
    ) -> ToolResponse:
        req = RegisterToolRequest(
            tool_id=tool_id,
            name=name,
            kind=kind,
            description=description,
            input_schema=input_schema,
            pinned_definition_digest=pinned_definition_digest,
            trust_level=trust_level,
            side_effect_class=side_effect_class,
            default_replay_policy=default_replay_policy,
            endpoint_url=endpoint_url,
            root_dir=root_dir,
            timeout_ms=timeout_ms,
        )
        resp = self._client.post("/v1/tools", json=req.model_dump(mode="json", exclude_none=True))
        _raise_for_orbit_error(resp)
        return ToolResponse.model_validate(resp.json())

    def list_tools(self) -> ListToolsResponse:
        resp = self._client.get("/v1/tools")
        _raise_for_orbit_error(resp)
        return ListToolsResponse.model_validate(resp.json())

    def approve_tool_pin(self, tool_id: UUID, pinned_definition_digest: str) -> ToolResponse:
        resp = self._client.post(
            f"/v1/tools/{tool_id}/approve-pin",
            json={"pinned_definition_digest": pinned_definition_digest},
        )
        _raise_for_orbit_error(resp)
        return ToolResponse.model_validate(resp.json())

    def read_artifact_slice(
        self, digest: str, *, offset: int = 0, limit: int = 4096
    ) -> ArtifactSliceResponse:
        resp = self._client.get(
            f"/v1/artifacts/{digest}/slice",
            params={"offset": offset, "limit": limit},
        )
        _raise_for_orbit_error(resp)
        return ArtifactSliceResponse.model_validate(resp.json())

    def submit_dag(
        self,
        *,
        workflow_id: UUID,
        nodes: list[DagNodeSpec | dict[str, Any]],
        failure_policy: DagFailurePolicy = DagFailurePolicy.FAIL_FAST,
        supervision_policy: dict[str, Any] | None = None,
    ) -> SubmitDagResponse:
        parsed_nodes = [
            n if isinstance(n, DagNodeSpec) else DagNodeSpec.model_validate(n) for n in nodes
        ]
        req = SubmitDagRequest(
            workflow_id=workflow_id,
            failure_policy=failure_policy,
            supervision_policy=supervision_policy,
            nodes=parsed_nodes,
        )
        resp = self._client.post(
            "/v1/workflows/dag", json=req.model_dump(mode="json", exclude_none=True)
        )
        _raise_for_orbit_error(resp)
        return SubmitDagResponse.model_validate(resp.json())

    def get_workflow(self, workflow_id: UUID) -> WorkflowSummaryResponse:
        resp = self._client.get(f"/v1/workflows/{workflow_id}")
        _raise_for_orbit_error(resp)
        return WorkflowSummaryResponse.model_validate(resp.json())

    def get_barrier(self, barrier_id: UUID) -> BarrierResponse:
        resp = self._client.get(f"/v1/barriers/{barrier_id}")
        _raise_for_orbit_error(resp)
        return BarrierResponse.model_validate(resp.json())

    def list_state(
        self,
        *,
        scope: StateScope | str | None = None,
        scope_id: str | None = None,
    ) -> list[StateSummaryDto]:
        params: dict[str, str] = {}
        if scope is not None:
            params["scope_kind"] = scope.value if isinstance(scope, StateScope) else str(scope)
        if scope_id is not None:
            params["scope_id"] = scope_id
        resp = self._client.get("/v1/state", params=params)
        _raise_for_orbit_error(resp)
        return [StateSummaryDto.model_validate(item) for item in resp.json()]

    def get_state(
        self, scope: StateScope | str, scope_id: str, key: str
    ) -> StateEntryResponse:
        scope_val = scope.value if isinstance(scope, StateScope) else str(scope)
        resp = self._client.get(f"/v1/state/{scope_val}/{scope_id}/{key}")
        _raise_for_orbit_error(resp)
        return StateEntryResponse.model_validate(resp.json())

    def list_state_conflicts(
        self,
        *,
        workflow_id: UUID | None = None,
        scope: StateScope | str | None = None,
        scope_id: str | None = None,
        key: str | None = None,
    ) -> list[StateConflictRecordDto]:
        params: dict[str, str] = {}
        if workflow_id is not None:
            params["workflow_id"] = str(workflow_id)
        if scope is not None:
            params["scope_kind"] = scope.value if isinstance(scope, StateScope) else str(scope)
        if scope_id is not None:
            params["scope_id"] = scope_id
        if key is not None:
            params["key"] = key
        resp = self._client.get("/v1/state/conflicts", params=params)
        _raise_for_orbit_error(resp)
        return [StateConflictRecordDto.model_validate(item) for item in resp.json()]

    def list_leases(self) -> list[LeaseResponse]:
        resp = self._client.get("/v1/leases")
        _raise_for_orbit_error(resp)
        return [LeaseResponse.model_validate(item) for item in resp.json()]

    def list_dlq(
        self,
        *,
        workflow_id: UUID | None = None,
        mailbox_id: str | None = None,
    ) -> list[MailboxMessageResponse]:
        params: dict[str, str] = {}
        if workflow_id is not None:
            params["workflow_id"] = str(workflow_id)
        if mailbox_id is not None:
            params["mailbox_id"] = mailbox_id
        resp = self._client.get("/v1/dlq", params=params)
        _raise_for_orbit_error(resp)
        return [MailboxMessageResponse.model_validate(item) for item in resp.json()]

    def set_supervision_policy(self, workflow_id: UUID, policy: dict[str, Any]) -> None:
        resp = self._client.post(
            f"/v1/workflows/{workflow_id}/supervision",
            json={"policy": policy},
        )
        _raise_for_orbit_error(resp)

    def subscribe_topic(
        self,
        *,
        workflow_id: UUID,
        topic: str,
        mailbox_id: str,
    ) -> TopicSubscriptionDto:
        resp = self._client.post(
            "/v1/topics/subscribe",
            json={"workflow_id": str(workflow_id), "topic": topic, "mailbox_id": mailbox_id},
        )
        _raise_for_orbit_error(resp)
        return TopicSubscriptionDto.model_validate(resp.json())

    def register_model(
        self,
        *,
        model_id: str,
        provider: str,
        display_name: str,
        capabilities: list[ModelCapability | str],
        context_window_tokens: int,
        cost_tier: ModelCostTier | str,
        input_nano_usd_per_token: int,
        output_nano_usd_per_token: int,
        expected_latency_ms: int,
        health: ModelHealthStatus | str = ModelHealthStatus.HEALTHY,
        enabled: bool = True,
    ) -> ModelResponse:
        tier_val = cost_tier.value if isinstance(cost_tier, ModelCostTier) else str(cost_tier)
        payload = {
            "model_id": model_id,
            "provider": provider,
            "display_name": display_name,
            "capabilities": [
                c.value if isinstance(c, ModelCapability) else str(c) for c in capabilities
            ],
            "context_window_tokens": context_window_tokens,
            "cost_tier": tier_val,
            "input_nano_usd_per_token": input_nano_usd_per_token,
            "output_nano_usd_per_token": output_nano_usd_per_token,
            "expected_latency_ms": expected_latency_ms,
            "health": health.value if isinstance(health, ModelHealthStatus) else str(health),
            "enabled": enabled,
        }
        resp = self._client.post("/v1/models", json=payload)
        _raise_for_orbit_error(resp)
        return ModelResponse.model_validate(resp.json())

    def list_models(self) -> list[ModelResponse]:
        resp = self._client.get("/v1/models")
        _raise_for_orbit_error(resp)
        return [ModelResponse.model_validate(m) for m in resp.json()["models"]]

    def list_providers(self) -> list[ProviderResponse]:
        resp = self._client.get("/v1/providers")
        _raise_for_orbit_error(resp)
        return ListProvidersResponse.model_validate(resp.json()).providers

    def register_provider(
        self,
        *,
        provider_id: str,
        display_name: str,
        base_url: str,
        protocol: ProviderProtocol | str = ProviderProtocol.OPEN_AI_COMPATIBLE,
        auth_scheme: dict[str, Any] | None = None,
        default_headers: dict[str, str] | None = None,
        quirks: dict[str, Any] | None = None,
        default_rpm: int | None = None,
        default_tpm: int | None = None,
        enabled: bool = True,
    ) -> ProviderResponse:
        proto_val = protocol.value if isinstance(protocol, ProviderProtocol) else str(protocol)
        payload: dict[str, Any] = {
            "provider_id": provider_id,
            "display_name": display_name,
            "protocol": proto_val,
            "base_url": base_url,
            "enabled": enabled,
        }
        if auth_scheme is not None:
            payload["auth_scheme"] = auth_scheme
        if default_headers is not None:
            payload["default_headers"] = default_headers
        if quirks is not None:
            payload["quirks"] = quirks
        if default_rpm is not None:
            payload["default_rpm"] = default_rpm
        if default_tpm is not None:
            payload["default_tpm"] = default_tpm
        resp = self._client.post("/v1/providers", json=payload)
        _raise_for_orbit_error(resp)
        return ProviderResponse.model_validate(resp.json())

    def set_model_health(
        self, model_id: str, health: ModelHealthStatus | str
    ) -> ModelResponse:
        health_val = health.value if isinstance(health, ModelHealthStatus) else str(health)
        resp = self._client.post(
            f"/v1/models/{model_id}/health", json={"health": health_val}
        )
        _raise_for_orbit_error(resp)
        return ModelResponse.model_validate(resp.json())

    def route_model(
        self,
        *,
        policy: dict[str, Any],
        task_id: UUID | None = None,
        budget_pressure_restrict_premium: bool = False,
    ) -> RoutingDecisionResponse:
        payload: dict[str, Any] = {
            "policy": policy,
            "budget_pressure_restrict_premium": budget_pressure_restrict_premium,
        }
        if task_id is not None:
            payload["task_id"] = str(task_id)
        resp = self._client.post("/v1/models/route", json=payload)
        _raise_for_orbit_error(resp)
        return RoutingDecisionResponse.model_validate(resp.json())

    def create_plan(
        self,
        *,
        goal: str,
        workflow_id: UUID | None = None,
        planner_config: dict[str, Any] | None = None,
        capability_ceiling: list[dict[str, Any]] | None = None,
        available_agent_ids: list[UUID] | None = None,
        auto_execute: bool = True,
    ) -> ExecutionPlanResponse:
        payload: dict[str, Any] = {
            "goal": goal,
            "auto_execute": auto_execute,
        }
        if workflow_id is not None:
            payload["workflow_id"] = str(workflow_id)
        if planner_config is not None:
            payload["planner_config"] = planner_config
        if capability_ceiling is not None:
            payload["capability_ceiling"] = capability_ceiling
        if available_agent_ids is not None:
            payload["available_agent_ids"] = [str(a) for a in available_agent_ids]
        resp = self._client.post(
            "/v1/plans", json=payload, timeout=max(self._timeout, 240.0)
        )
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    def list_plans(self) -> ListPlansResponse:
        resp = self._client.get("/v1/plans")
        _raise_for_orbit_error(resp)
        return ListPlansResponse.model_validate(resp.json())

    def get_plan(self, plan_id: UUID) -> ExecutionPlanResponse:
        resp = self._client.get(f"/v1/plans/{plan_id}")
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    def approve_plan(self, plan_id: UUID) -> ExecutionPlanResponse:
        resp = self._client.post(f"/v1/plans/{plan_id}/approve")
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    def replan(
        self,
        plan_id: UUID,
        *,
        failed_node_key: str,
        reason: str,
    ) -> ExecutionPlanResponse:
        payload: dict[str, Any] = {
            "failed_node_key": failed_node_key,
            "failure_reason": reason,
        }
        resp = self._client.post(
            f"/v1/plans/{plan_id}/replan",
            json=payload,
            timeout=max(self._timeout, 240.0),
        )
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    def build_context(
        self,
        *,
        workflow_id: UUID,
        target_task_id: UUID,
        target_model_id: str | None = None,
        upstream_task_ids: list[UUID] | None = None,
        blackboard_keys: list[dict[str, Any]] | None = None,
        artifact_refs: list[dict[str, Any]] | None = None,
        budget_config: dict[str, Any] | None = None,
    ) -> ContextBundle:
        payload: dict[str, Any] = {
            "workflow_id": str(workflow_id),
            "target_task_id": str(target_task_id),
            "upstream_task_ids": [str(u) for u in (upstream_task_ids or [])],
            "blackboard_keys": blackboard_keys or [],
            "artifact_refs": artifact_refs or [],
        }
        if target_model_id is not None:
            payload["target_model_id"] = target_model_id
        if budget_config is not None:
            payload["budget_config"] = budget_config
        resp = self._client.post("/v1/context/build", json=payload)
        _raise_for_orbit_error(resp)
        return ContextBundleResponse.model_validate(resp.json()).bundle

    def list_context_bundles(self, workflow_id: UUID) -> ListContextBundlesResponse:
        resp = self._client.get(f"/v1/workflows/{workflow_id}/context-bundles")
        _raise_for_orbit_error(resp)
        return ListContextBundlesResponse.model_validate(resp.json())

    def run_verification(
        self,
        *,
        workflow_id: UUID,
        target_output: Any,
        policy: dict[str, Any],
        plan_id: UUID | None = None,
        task_id: UUID | None = None,
        capability_ceiling: list[dict[str, Any]] | None = None,
    ) -> VerificationResponse:
        payload: dict[str, Any] = {
            "workflow_id": str(workflow_id),
            "target_output": target_output,
            "policy": policy,
        }
        if plan_id is not None:
            payload["plan_id"] = str(plan_id)
        if task_id is not None:
            payload["task_id"] = str(task_id)
        if capability_ceiling is not None:
            payload["capability_ceiling"] = capability_ceiling
        resp = self._client.post(
            "/v1/verifications/run",
            json=payload,
            timeout=max(self._timeout, 240.0),
        )
        _raise_for_orbit_error(resp)
        return VerificationResponse.model_validate(resp.json())

    def get_verification(self, verification_id: UUID) -> VerificationResponse:
        resp = self._client.get(f"/v1/verifications/{verification_id}")
        _raise_for_orbit_error(resp)
        return VerificationResponse.model_validate(resp.json())

    def list_verifications(self, workflow_id: UUID) -> ListVerificationsResponse:
        resp = self._client.get(f"/v1/workflows/{workflow_id}/verifications")
        _raise_for_orbit_error(resp)
        return ListVerificationsResponse.model_validate(resp.json())

    def create_tenant(
        self,
        *,
        tenant_id: str,
        display_name: str,
        quota: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "tenant_id": tenant_id,
            "display_name": display_name,
        }
        if quota is not None:
            payload["quota"] = quota
        resp = self._client.post("/v1/tenants", json=payload)
        _raise_for_orbit_error(resp)
        return resp.json()

    def list_tenants(self) -> dict[str, Any]:
        resp = self._client.get("/v1/tenants")
        _raise_for_orbit_error(resp)
        return resp.json()

    def update_tenant_status(self, tenant_id: str, status: str) -> dict[str, Any]:
        resp = self._client.patch(f"/v1/tenants/{tenant_id}", json={"status": status})
        _raise_for_orbit_error(resp)
        return resp.json()

    def create_api_key(
        self,
        *,
        tenant_id: str,
        name: str,
        roles: list[str],
        expires_in_seconds: int | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "tenant_id": tenant_id,
            "name": name,
            "roles": roles,
        }
        if expires_in_seconds is not None:
            payload["expires_in_seconds"] = expires_in_seconds
        resp = self._client.post("/v1/auth/keys", json=payload)
        _raise_for_orbit_error(resp)
        return resp.json()

    def list_api_keys(self, tenant_id: str | None = None) -> dict[str, Any]:
        params = {"tenant_id": tenant_id} if tenant_id else None
        resp = self._client.get("/v1/auth/keys", params=params)
        _raise_for_orbit_error(resp)
        return resp.json()

    def revoke_api_key(self, key_id: UUID | str) -> dict[str, Any]:
        resp = self._client.delete(f"/v1/auth/keys/{key_id}")
        _raise_for_orbit_error(resp)
        return resp.json()

    def export_audit(
        self,
        *,
        since: str | None = None,
        limit: int | None = None,
    ) -> dict[str, Any]:
        params: dict[str, Any] = {}
        if since is not None:
            params["since"] = since
        if limit is not None:
            params["limit"] = limit
        resp = self._client.get("/v1/audit/export", params=params or None)
        _raise_for_orbit_error(resp)
        return resp.json()

    def dashboard_summary(self) -> dict[str, Any]:
        resp = self._client.get("/v1/dashboard/summary")
        _raise_for_orbit_error(resp)
        return resp.json()

    def pending_approvals(self) -> dict[str, Any]:
        resp = self._client.get("/v1/approvals/pending")
        _raise_for_orbit_error(resp)
        return resp.json()


class AsyncOrbitClient:
    """Thin asynchronous client for ORBIT's `/v1` HTTP/JSON control plane."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:8080",
        api_key: str | None = None,
        bearer_token: str | None = None,
        timeout: float | None = None,
    ) -> None:
        self._timeout = _default_http_timeout(timeout)
        self._client = httpx.AsyncClient(
            base_url=base_url.rstrip("/"),
            headers=_headers(api_key=api_key, bearer_token=bearer_token),
            timeout=self._timeout,
        )

    async def close(self) -> None:
        await self._client.aclose()

    async def __aenter__(self) -> AsyncOrbitClient:
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.close()

    async def health(self) -> HealthResponse:
        resp = await self._client.get("/v1/health")
        _raise_for_orbit_error(resp)
        return HealthResponse.model_validate(resp.json())

    async def dashboard_summary(self) -> dict[str, Any]:
        resp = await self._client.get("/v1/dashboard/summary")
        _raise_for_orbit_error(resp)
        return resp.json()

    async def pending_approvals(self) -> dict[str, Any]:
        resp = await self._client.get("/v1/approvals/pending")
        _raise_for_orbit_error(resp)
        return resp.json()

    async def submit_task(
        self,
        *,
        workflow_id: UUID,
        agent_id: UUID,
        agent_version: str,
        idempotency_key: str,
        input_data: Any,
        priority: TaskPriority = TaskPriority.NORMAL,
        requested_capabilities: list[CapabilityGrantDto] | None = None,
        budget_override: BudgetLimits | None = None,
        deadline_at: datetime | None = None,
        required_tags: list[str] | None = None,
        supervision_policy: dict[str, Any] | None = None,
    ) -> TaskResponse:
        req = SubmitTaskRequest(
            workflow_id=workflow_id,
            agent_id=agent_id,
            agent_version=agent_version,
            idempotency_key=idempotency_key,
            priority=priority,
            input=input_data,
            requested_capabilities=requested_capabilities or [],
            budget_override=budget_override,
            deadline_at=deadline_at,
            required_tags=required_tags or [],
            supervision_policy=supervision_policy,
        )
        resp = await self._client.post(
            "/v1/tasks", json=req.model_dump(mode="json", exclude_none=True)
        )
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    async def get_task(self, task_id: UUID) -> TaskResponse:
        resp = await self._client.get(f"/v1/tasks/{task_id}")
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    async def submit_dag(
        self,
        *,
        workflow_id: UUID,
        nodes: list[DagNodeSpec | dict[str, Any]],
        failure_policy: DagFailurePolicy = DagFailurePolicy.FAIL_FAST,
        supervision_policy: dict[str, Any] | None = None,
    ) -> SubmitDagResponse:
        parsed_nodes = [
            n if isinstance(n, DagNodeSpec) else DagNodeSpec.model_validate(n) for n in nodes
        ]
        req = SubmitDagRequest(
            workflow_id=workflow_id,
            failure_policy=failure_policy,
            supervision_policy=supervision_policy,
            nodes=parsed_nodes,
        )
        resp = await self._client.post(
            "/v1/workflows/dag", json=req.model_dump(mode="json", exclude_none=True)
        )
        _raise_for_orbit_error(resp)
        return SubmitDagResponse.model_validate(resp.json())

    async def get_workflow(self, workflow_id: UUID) -> WorkflowSummaryResponse:
        resp = await self._client.get(f"/v1/workflows/{workflow_id}")
        _raise_for_orbit_error(resp)
        return WorkflowSummaryResponse.model_validate(resp.json())

    async def get_barrier(self, barrier_id: UUID) -> BarrierResponse:
        resp = await self._client.get(f"/v1/barriers/{barrier_id}")
        _raise_for_orbit_error(resp)
        return BarrierResponse.model_validate(resp.json())

    async def replay_execution(
        self,
        execution_id: UUID,
        *,
        mode: ExecutionMode = ExecutionMode.RECORDED_REPLAY,
        fork_after_step: str | None = None,
        input_override: Any | None = None,
    ) -> ReplayTaskResponse:
        req = ReplayTaskRequest(
            mode=mode,
            fork_after_step=fork_after_step,
            input_override=input_override,
        )
        resp = await self._client.post(
            f"/v1/executions/{execution_id}/replay",
            json=req.model_dump(mode="json"),
        )
        _raise_for_orbit_error(resp)
        return ReplayTaskResponse.model_validate(resp.json())

    async def list_state(
        self,
        *,
        scope: StateScope | str | None = None,
        scope_id: str | None = None,
    ) -> list[StateSummaryDto]:
        params: dict[str, str] = {}
        if scope is not None:
            params["scope_kind"] = scope.value if isinstance(scope, StateScope) else str(scope)
        if scope_id is not None:
            params["scope_id"] = scope_id
        resp = await self._client.get("/v1/state", params=params)
        _raise_for_orbit_error(resp)
        return [StateSummaryDto.model_validate(item) for item in resp.json()]

    async def get_state(
        self, scope: StateScope | str, scope_id: str, key: str
    ) -> StateEntryResponse:
        scope_val = scope.value if isinstance(scope, StateScope) else str(scope)
        resp = await self._client.get(f"/v1/state/{scope_val}/{scope_id}/{key}")
        _raise_for_orbit_error(resp)
        return StateEntryResponse.model_validate(resp.json())

    async def list_state_conflicts(
        self,
        *,
        workflow_id: UUID | None = None,
        scope: StateScope | str | None = None,
        scope_id: str | None = None,
        key: str | None = None,
    ) -> list[StateConflictRecordDto]:
        params: dict[str, str] = {}
        if workflow_id is not None:
            params["workflow_id"] = str(workflow_id)
        if scope is not None:
            params["scope_kind"] = scope.value if isinstance(scope, StateScope) else str(scope)
        if scope_id is not None:
            params["scope_id"] = scope_id
        if key is not None:
            params["key"] = key
        resp = await self._client.get("/v1/state/conflicts", params=params)
        _raise_for_orbit_error(resp)
        return [StateConflictRecordDto.model_validate(item) for item in resp.json()]

    async def list_leases(self) -> list[LeaseResponse]:
        resp = await self._client.get("/v1/leases")
        _raise_for_orbit_error(resp)
        return [LeaseResponse.model_validate(item) for item in resp.json()]

    async def list_dlq(
        self,
        *,
        workflow_id: UUID | None = None,
        mailbox_id: str | None = None,
    ) -> list[MailboxMessageResponse]:
        params: dict[str, str] = {}
        if workflow_id is not None:
            params["workflow_id"] = str(workflow_id)
        if mailbox_id is not None:
            params["mailbox_id"] = mailbox_id
        resp = await self._client.get("/v1/dlq", params=params)
        _raise_for_orbit_error(resp)
        return [MailboxMessageResponse.model_validate(item) for item in resp.json()]

    async def create_plan(
        self,
        *,
        goal: str,
        workflow_id: UUID | None = None,
        planner_config: dict[str, Any] | None = None,
        capability_ceiling: list[dict[str, Any]] | None = None,
        available_agent_ids: list[UUID] | None = None,
        auto_execute: bool = True,
    ) -> ExecutionPlanResponse:
        payload: dict[str, Any] = {
            "goal": goal,
            "auto_execute": auto_execute,
        }
        if workflow_id is not None:
            payload["workflow_id"] = str(workflow_id)
        if planner_config is not None:
            payload["planner_config"] = planner_config
        if capability_ceiling is not None:
            payload["capability_ceiling"] = capability_ceiling
        if available_agent_ids is not None:
            payload["available_agent_ids"] = [str(a) for a in available_agent_ids]
        resp = await self._client.post("/v1/plans", json=payload)
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    async def list_plans(self) -> ListPlansResponse:
        resp = await self._client.get("/v1/plans")
        _raise_for_orbit_error(resp)
        return ListPlansResponse.model_validate(resp.json())

    async def get_plan(self, plan_id: UUID) -> ExecutionPlanResponse:
        resp = await self._client.get(f"/v1/plans/{plan_id}")
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    async def approve_plan(self, plan_id: UUID) -> ExecutionPlanResponse:
        resp = await self._client.post(f"/v1/plans/{plan_id}/approve")
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    async def replan(
        self,
        plan_id: UUID,
        *,
        failed_node_key: str,
        reason: str,
    ) -> ExecutionPlanResponse:
        payload: dict[str, Any] = {
            "failed_node_key": failed_node_key,
            "failure_reason": reason,
        }
        resp = await self._client.post(f"/v1/plans/{plan_id}/replan", json=payload)
        _raise_for_orbit_error(resp)
        return ExecutionPlanResponse.model_validate(resp.json())

    async def build_context(
        self,
        *,
        workflow_id: UUID,
        target_task_id: UUID,
        target_model_id: str | None = None,
        upstream_task_ids: list[UUID] | None = None,
        blackboard_keys: list[dict[str, Any]] | None = None,
        artifact_refs: list[dict[str, Any]] | None = None,
        budget_config: dict[str, Any] | None = None,
    ) -> ContextBundle:
        payload: dict[str, Any] = {
            "workflow_id": str(workflow_id),
            "target_task_id": str(target_task_id),
            "upstream_task_ids": [str(u) for u in (upstream_task_ids or [])],
            "blackboard_keys": blackboard_keys or [],
            "artifact_refs": artifact_refs or [],
        }
        if target_model_id is not None:
            payload["target_model_id"] = target_model_id
        if budget_config is not None:
            payload["budget_config"] = budget_config
        resp = await self._client.post("/v1/context/build", json=payload)
        _raise_for_orbit_error(resp)
        return ContextBundleResponse.model_validate(resp.json()).bundle

    async def list_context_bundles(self, workflow_id: UUID) -> ListContextBundlesResponse:
        resp = await self._client.get(f"/v1/workflows/{workflow_id}/context-bundles")
        _raise_for_orbit_error(resp)
        return ListContextBundlesResponse.model_validate(resp.json())

    async def run_verification(
        self,
        *,
        workflow_id: UUID,
        target_output: Any,
        policy: dict[str, Any],
        plan_id: UUID | None = None,
        task_id: UUID | None = None,
        capability_ceiling: list[dict[str, Any]] | None = None,
    ) -> VerificationResponse:
        payload: dict[str, Any] = {
            "workflow_id": str(workflow_id),
            "target_output": target_output,
            "policy": policy,
        }
        if plan_id is not None:
            payload["plan_id"] = str(plan_id)
        if task_id is not None:
            payload["task_id"] = str(task_id)
        if capability_ceiling is not None:
            payload["capability_ceiling"] = capability_ceiling
        resp = await self._client.post("/v1/verifications/run", json=payload)
        _raise_for_orbit_error(resp)
        return VerificationResponse.model_validate(resp.json())

    async def get_verification(self, verification_id: UUID) -> VerificationResponse:
        resp = await self._client.get(f"/v1/verifications/{verification_id}")
        _raise_for_orbit_error(resp)
        return VerificationResponse.model_validate(resp.json())

    async def list_verifications(self, workflow_id: UUID) -> ListVerificationsResponse:
        resp = await self._client.get(f"/v1/workflows/{workflow_id}/verifications")
        _raise_for_orbit_error(resp)
        return ListVerificationsResponse.model_validate(resp.json())

    async def list_providers(self) -> list[ProviderResponse]:
        resp = await self._client.get("/v1/providers")
        _raise_for_orbit_error(resp)
        return ListProvidersResponse.model_validate(resp.json()).providers

    async def register_provider(
        self,
        *,
        provider_id: str,
        display_name: str,
        base_url: str,
        protocol: ProviderProtocol | str = ProviderProtocol.OPEN_AI_COMPATIBLE,
        auth_scheme: dict[str, Any] | None = None,
        default_headers: dict[str, str] | None = None,
        quirks: dict[str, Any] | None = None,
        default_rpm: int | None = None,
        default_tpm: int | None = None,
        enabled: bool = True,
    ) -> ProviderResponse:
        proto_val = protocol.value if isinstance(protocol, ProviderProtocol) else str(protocol)
        payload: dict[str, Any] = {
            "provider_id": provider_id,
            "display_name": display_name,
            "protocol": proto_val,
            "base_url": base_url,
            "enabled": enabled,
        }
        if auth_scheme is not None:
            payload["auth_scheme"] = auth_scheme
        if default_headers is not None:
            payload["default_headers"] = default_headers
        if quirks is not None:
            payload["quirks"] = quirks
        if default_rpm is not None:
            payload["default_rpm"] = default_rpm
        if default_tpm is not None:
            payload["default_tpm"] = default_tpm
        resp = await self._client.post("/v1/providers", json=payload)
        _raise_for_orbit_error(resp)
        return ProviderResponse.model_validate(resp.json())
