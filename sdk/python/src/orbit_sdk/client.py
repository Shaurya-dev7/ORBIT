"""Thin synchronous and asynchronous HTTP/JSON clients over ORBIT `/v1/...`."""

from __future__ import annotations

import hashlib
import hmac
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
    BatchToolCall,
    BudgetLimits,
    CancelTaskRequest,
    CapabilityGrantDto,
    CheckpointDto,
    ClearSteeringResponse,
    CompactContextResponse,
    ContextBundle,
    ContextBundleResponse,
    DagFailurePolicy,
    DagNodeSpec,
    EffectResponse,
    ExecutionEventsResponse,
    ExecutionMode,
    ExecutionPlanResponse,
    ExecutionResponse,
    GoalExecutionMode,
    GoalResponse,
    HealthResponse,
    InvokeToolBatchResponse,
    LeaseResponse,
    ListAgentsResponse,
    ListContextBundlesResponse,
    ListGoalsResponse,
    ListPlansResponse,
    ListProvidersResponse,
    ListSteeringResponse,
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
    QuarantinedExtractPolicy,
    QuarantinedExtractResponse,
    RegisterAgentRequest,
    RegisterToolRequest,
    ReplayTaskRequest,
    ReplayTaskResponse,
    ResolvedEffectTarget,
    RoutingDecisionResponse,
    SearchStateResponse,
    SearchToolsResponse,
    StateConflictRecordDto,
    StateEntryResponse,
    StateScope,
    StateSummaryDto,
    SteeringDirectiveResponse,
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


def verify_orbit_webhook_signature(
    secret: str, raw_body: bytes | str, signature_header: str
) -> bool:
    """Verifies `X-Orbit-Signature: sha256=<hex>` from an `http_push` dispatch in constant time."""
    if not signature_header:
        return False
    provided = signature_header.strip()
    if provided.lower().startswith("sha256="):
        provided = provided[7:]
    body_bytes = raw_body.encode("utf-8") if isinstance(raw_body, str) else raw_body
    expected = hmac.new(secret.encode("utf-8"), body_bytes, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected.lower(), provided.lower())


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
        description: str = "",
        skills: list[str] | None = None,
        input_schema: dict[str, Any] | None = None,
        output_schema: dict[str, Any] | None = None,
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
            description=description,
            skills=skills or [],
            input_schema=input_schema,
            output_schema=output_schema,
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
        auto_steer_topics: list[str] | None = None,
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
            auto_steer_topics=auto_steer_topics or [],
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

    def search_state(
        self,
        query: str,
        *,
        task_id: UUID | None = None,
        attempt_epoch: int | None = None,
        scope_kind: StateScope | str | None = None,
        scope_id: str | UUID | None = None,
        tags: list[str] | None = None,
        limit: int = 10,
        include_snippet: bool = True,
        hydrate_top_k: int | None = None,
        max_hydrated_bytes: int | None = None,
        query_embedding: list[float] | None = None,
        rrf_k: float | None = None,
    ) -> SearchStateResponse:
        payload: dict[str, Any] = {
            "query": query,
            "limit": limit,
            "include_snippet": include_snippet,
        }
        if task_id is not None:
            payload["task_id"] = str(task_id)
        if attempt_epoch is not None:
            payload["attempt_epoch"] = attempt_epoch
        if scope_kind is not None:
            payload["scope_kind"] = (
                scope_kind.value if isinstance(scope_kind, StateScope) else str(scope_kind)
            )
        if scope_id is not None:
            payload["scope_id"] = str(scope_id)
        if tags is not None:
            payload["tags"] = tags
        if hydrate_top_k is not None:
            payload["hydrate_top_k"] = hydrate_top_k
        if max_hydrated_bytes is not None:
            payload["max_hydrated_bytes"] = max_hydrated_bytes
        if query_embedding is not None:
            payload["query_embedding"] = query_embedding
        if rrf_k is not None:
            payload["rrf_k"] = rrf_k
        resp = self._client.post("/v1/state/search", json=payload)
        _raise_for_orbit_error(resp)
        return SearchStateResponse.model_validate(resp.json())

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

    def steer_task(
        self,
        task_id: UUID | str,
        message: str,
        *,
        priority: str | None = None,
        persistent: bool = False,
    ) -> SteeringDirectiveResponse:
        payload: dict[str, Any] = {"message": message, "persistent": persistent}
        if priority is not None:
            payload["priority"] = priority
        resp = self._client.post(f"/v1/tasks/{task_id}/steer", json=payload)
        _raise_for_orbit_error(resp)
        return SteeringDirectiveResponse.model_validate(resp.json())

    def clear_steering_directive(
        self, task_id: UUID | str, directive_id: UUID | str
    ) -> ClearSteeringResponse:
        resp = self._client.delete(f"/v1/tasks/{task_id}/steer/{directive_id}")
        _raise_for_orbit_error(resp)
        return ClearSteeringResponse.model_validate(resp.json())

    def list_steering(self, task_id: UUID | str) -> ListSteeringResponse:
        resp = self._client.get(f"/v1/tasks/{task_id}/steering")
        _raise_for_orbit_error(resp)
        return ListSteeringResponse.model_validate(resp.json())

    def compact_context(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        messages: list[dict[str, Any]],
        *,
        context_window_tokens: int | None = None,
        preserve_recent_turns: int | None = None,
    ) -> CompactContextResponse:
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "messages": messages,
        }
        if context_window_tokens is not None:
            payload["context_window_tokens"] = context_window_tokens
        if preserve_recent_turns is not None:
            payload["preserve_recent_turns"] = preserve_recent_turns
        resp = self._client.post("/v1/context/compact", json=payload)
        _raise_for_orbit_error(resp)
        return CompactContextResponse.model_validate(resp.json())

    def search_tools(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        query: str,
        *,
        max_results: int | None = None,
        side_effect_filter: str | None = None,
        include_schemas: bool | None = None,
    ) -> SearchToolsResponse:
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "query": query,
        }
        if max_results is not None:
            payload["max_results"] = max_results
        if side_effect_filter is not None:
            payload["side_effect_filter"] = side_effect_filter
        if include_schemas is not None:
            payload["include_schemas"] = include_schemas
        resp = self._client.post("/v1/tools/search", json=payload)
        _raise_for_orbit_error(resp)
        return SearchToolsResponse.model_validate(resp.json())

    def invoke_tool_batch(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        calls: list[BatchToolCall | dict[str, Any]],
        *,
        max_concurrency: int | None = None,
    ) -> InvokeToolBatchResponse:
        serialized = [
            c.model_dump(exclude_none=True) if isinstance(c, BatchToolCall) else c for c in calls
        ]
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "calls": serialized,
        }
        if max_concurrency is not None:
            payload["max_concurrency"] = max_concurrency
        resp = self._client.post("/v1/tools/batch", json=payload)
        _raise_for_orbit_error(resp)
        return InvokeToolBatchResponse.model_validate(resp.json())

    def quarantined_extract(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        *,
        untrusted_text: str,
        extraction_goal: str,
        output_schema: dict[str, Any],
        model: str | None = None,
        routing_policy: dict[str, Any] | None = None,
        policy: QuarantinedExtractPolicy | dict[str, Any] | None = None,
    ) -> QuarantinedExtractResponse:
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "untrusted_text": untrusted_text,
            "extraction_goal": extraction_goal,
            "output_schema": output_schema,
        }
        if model is not None:
            payload["model"] = model
        if routing_policy is not None:
            payload["routing_policy"] = routing_policy
        if policy is not None:
            payload["policy"] = (
                policy.model_dump(mode="json")
                if isinstance(policy, QuarantinedExtractPolicy)
                else policy
            )
        resp = self._client.post("/v1/quarantine/extract", json=payload)
        _raise_for_orbit_error(resp)
        return QuarantinedExtractResponse.model_validate(resp.json())

    def responses_create(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        *,
        model: str = "auto",
        input_data: Any,
        instructions: str | None = None,
        max_output_tokens: int | None = None,
        temperature: float | None = None,
        tools: list[dict[str, Any]] | None = None,
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        step_key: str | None = None,
        task_token: str | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"model": model, "input": input_data}
        if instructions is not None:
            payload["instructions"] = instructions
        if max_output_tokens is not None:
            payload["max_output_tokens"] = max_output_tokens
        if temperature is not None:
            payload["temperature"] = temperature
        if tools is not None:
            payload["tools"] = tools
        if routing_policy is not None:
            payload["routing_policy"] = routing_policy
        if cache_policy is not None:
            payload["cache_policy"] = cache_policy
        if step_key is not None:
            payload["step_key"] = step_key
        headers = {
            "x-orbit-task-id": str(task_id),
            "x-orbit-attempt-epoch": str(attempt_epoch),
        }
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
        resp = self._client.post("/v1/responses", json=payload, headers=headers)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def create_embeddings(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        *,
        model: str,
        input_data: str | list[str],
        dimensions: int | None = None,
        encoding_format: str | None = None,
        step_key: str | None = None,
        task_token: str | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"model": model, "input": input_data}
        if dimensions is not None:
            payload["dimensions"] = dimensions
        if encoding_format is not None:
            payload["encoding_format"] = encoding_format
        if step_key is not None:
            payload["step_key"] = step_key
        headers = {
            "x-orbit-task-id": str(task_id),
            "x-orbit-attempt-epoch": str(attempt_epoch),
        }
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
        resp = self._client.post("/v1/embeddings", json=payload, headers=headers)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def worker_complete(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        output: Any,
        *,
        task_token: str | None = None,
    ) -> TaskResponse:
        headers: dict[str, str] = {}
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
            headers["x-orbit-task-id"] = str(task_id)
            headers["x-orbit-attempt-epoch"] = str(attempt_epoch)
        resp = self._client.post(
            f"/v1/tasks/{task_id}/worker-complete",
            json={"attempt_epoch": attempt_epoch, "output": output},
            headers=headers,
        )
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    def worker_fail(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        error: str,
        *,
        retryable: bool = False,
        task_token: str | None = None,
    ) -> TaskResponse:
        headers: dict[str, str] = {}
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
            headers["x-orbit-task-id"] = str(task_id)
            headers["x-orbit-attempt-epoch"] = str(attempt_epoch)
        resp = self._client.post(
            f"/v1/tasks/{task_id}/worker-fail",
            json={
                "attempt_epoch": attempt_epoch,
                "error": error,
                "retryable": retryable,
            },
            headers=headers,
        )
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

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

    def run_goal(
        self,
        goal: str,
        *,
        mode: GoalExecutionMode | str = GoalExecutionMode.AUTO,
        wait: bool = False,
        timeout_ms: int = 120_000,
        require_human_approval: bool = False,
        budget_limits: BudgetLimits | None = None,
        project_slug: str | None = None,
    ) -> GoalResponse:
        payload: dict[str, Any] = {
            "goal": goal,
            "mode": mode.value if isinstance(mode, GoalExecutionMode) else str(mode),
            "wait": wait,
            "timeout_ms": timeout_ms,
            "require_human_approval": require_human_approval,
        }
        if budget_limits is not None:
            payload["budget_limits"] = budget_limits.model_dump(
                mode="json", exclude_none=True
            )
        if project_slug is not None:
            payload["project_slug"] = project_slug
        resp = self._client.post(
            "/v1/goals", json=payload, timeout=max(self._timeout, 180.0)
        )
        _raise_for_orbit_error(resp)
        return GoalResponse.model_validate(resp.json())

    def get_goal(self, goal_id: UUID) -> GoalResponse:
        resp = self._client.get(f"/v1/goals/{goal_id}")
        _raise_for_orbit_error(resp)
        return GoalResponse.model_validate(resp.json())

    def list_goals(self, *, limit: int = 50) -> ListGoalsResponse:
        resp = self._client.get("/v1/goals", params={"limit": limit})
        _raise_for_orbit_error(resp)
        return ListGoalsResponse.model_validate(resp.json())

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

    def upsert_provider_key(self, provider: str, api_key: str) -> dict[str, Any]:
        resp = self._client.put(
            f"/v1/tenant/provider-keys/{provider}",
            json={"api_key": api_key},
        )
        _raise_for_orbit_error(resp)
        return resp.json()

    def list_provider_keys(self) -> dict[str, Any]:
        resp = self._client.get("/v1/tenant/provider-keys")
        _raise_for_orbit_error(resp)
        return resp.json()

    def delete_provider_key(self, provider: str) -> dict[str, Any]:
        resp = self._client.delete(f"/v1/tenant/provider-keys/{provider}")
        _raise_for_orbit_error(resp)
        return resp.json()

    def get_credits(self) -> dict[str, Any]:
        resp = self._client.get("/v1/tenant/credits")
        _raise_for_orbit_error(resp)
        return resp.json()

    def topup_tenant_credits(
        self,
        tenant_id: str,
        *,
        amount_nano_usd: int,
        external_ref: str | None = None,
        kind: str | None = None,
        description: str | None = None,
        enforce_credits: bool | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"amount_nano_usd": amount_nano_usd}
        if external_ref is not None:
            payload["external_ref"] = external_ref
        if kind is not None:
            payload["kind"] = kind
        if description is not None:
            payload["description"] = description
        if enforce_credits is not None:
            payload["enforce_credits"] = enforce_credits
        resp = self._client.post(f"/v1/tenants/{tenant_id}/credits/topup", json=payload)
        _raise_for_orbit_error(resp)
        return resp.json()

    def get_guardrails(self) -> dict[str, Any]:
        resp = self._client.get("/v1/tenant/guardrails")
        _raise_for_orbit_error(resp)
        return resp.json()

    def update_guardrails(
        self,
        *,
        pii_mode: str | None = None,
        pii_preset: str | None = None,
        daily_spend_cap_nano_usd: int | None = None,
        enforce_loop_healing: bool | None = None,
        enforce_disclosed_tool_surface: bool | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {}
        if pii_mode is not None:
            payload["pii_mode"] = pii_mode
        if pii_preset is not None:
            payload["pii_preset"] = pii_preset
        if daily_spend_cap_nano_usd is not None:
            payload["daily_spend_cap_nano_usd"] = daily_spend_cap_nano_usd
        if enforce_loop_healing is not None:
            payload["enforce_loop_healing"] = enforce_loop_healing
        if enforce_disclosed_tool_surface is not None:
            payload["enforce_disclosed_tool_surface"] = enforce_disclosed_tool_surface
        resp = self._client.put("/v1/tenant/guardrails", json=payload)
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

    # ------------------------------------------------------------------
    # Feature 1 (F1.1–F1.3): Workspaces, Quarantine, Receipts & Recovery
    # ------------------------------------------------------------------

    def register_workspace(
        self,
        name: str,
        root_path: str,
        *,
        project_id: str | None = None,
        enforcement_policy: str = "strict_os_enforced",
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "name": name,
            "root_path": root_path,
            "enforcement_policy": enforcement_policy,
        }
        if project_id is not None:
            payload["project_id"] = project_id
        resp = self._client.post("/v1/workspaces", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_workspaces(self) -> dict[str, Any]:
        resp = self._client.get("/v1/workspaces")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_workspace_files(self, workspace_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/workspaces/{workspace_id}/files")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_workspace_leases(self, workspace_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/workspaces/{workspace_id}/leases")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def workspace_read(
        self,
        workspace_id: UUID | str,
        rel_path: str,
        *,
        task_id: UUID | str | None = None,
        attempt_epoch: int | None = None,
        task_token: str | None = None,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {}
        if task_id is not None:
            headers["x-orbit-task-id"] = str(task_id)
        if attempt_epoch is not None:
            headers["x-orbit-attempt-epoch"] = str(attempt_epoch)
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
        payload: dict[str, Any] = {"rel_path": rel_path}
        if attempt_epoch is not None:
            payload["attempt_epoch"] = attempt_epoch
        resp = self._client.post(
            f"/v1/workspaces/{workspace_id}/read", json=payload, headers=headers
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def workspace_commit(
        self,
        workspace_id: UUID | str,
        ops: list[dict[str, Any]],
        *,
        task_id: UUID | str,
        attempt_epoch: int,
        sandbox_enforcement_tier: str = "unenforced_dev",
        base_tree_sha: str | None = None,
        post_tree_sha: str | None = None,
        diff_text: str | None = None,
        reservation_ttl_secs: int | None = 15,
        task_token: str | None = None,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {
            "x-orbit-task-id": str(task_id),
            "x-orbit-attempt-epoch": str(attempt_epoch),
        }
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
        payload: dict[str, Any] = {
            "attempt_epoch": attempt_epoch,
            "sandbox_enforcement_tier": sandbox_enforcement_tier,
            "ops": ops,
        }
        if base_tree_sha is not None:
            payload["base_tree_sha"] = base_tree_sha
        if post_tree_sha is not None:
            payload["post_tree_sha"] = post_tree_sha
        if diff_text is not None:
            payload["diff_text"] = diff_text
        if reservation_ttl_secs is not None:
            payload["reservation_ttl_secs"] = reservation_ttl_secs
        resp = self._client.post(
            f"/v1/workspaces/{workspace_id}/commit", json=payload, headers=headers
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def quarantine_task(self, task_id: UUID | str, reason: str) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/tasks/{task_id}/quarantine", json={"reason": reason}
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def clear_task_quarantine(self, task_id: UUID | str) -> dict[str, Any]:
        resp = self._client.post(f"/v1/tasks/{task_id}/quarantine/clear", json={})
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def mint_receipt(
        self, task_id: UUID | str, **payload: Any
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/tasks/{task_id}/receipts", json=payload
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_receipts(self, *, task_id: UUID | str | None = None) -> dict[str, Any]:
        params = {"task_id": str(task_id)} if task_id is not None else None
        resp = self._client.get("/v1/receipts", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def get_receipt(self, receipt_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/receipts/{receipt_id}")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def verify_receipt(
        self, receipt_id: UUID | str, *, strict_reject_revoked: bool = False
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/receipts/{receipt_id}/verify",
            json={"strict_reject_revoked": strict_reject_revoked},
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_receipt_keys(self) -> dict[str, Any]:
        resp = self._client.get("/v1/keys/receipts")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def rotate_receipt_key(self) -> dict[str, Any]:
        resp = self._client.post("/v1/keys/receipts/rotate")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def revoke_receipt_key(self, kid: str, reason: str) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/keys/receipts/{kid}/revoke", json={"reason": reason}
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_action_outcome_evidence(
        self, *, task_id: UUID | str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if task_id is not None:
            params["task_id"] = str(task_id)
        resp = self._client.get("/v1/evidence/action-outcomes", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def preview_recovery(
        self,
        workspace_id: UUID | str,
        target_task_id: UUID | str,
        *,
        scope: str = "full",
        acknowledge_irreversible_effects: bool = False,
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/workspaces/{workspace_id}/recover/preview",
            json={
                "target_task_id": str(target_task_id),
                "scope": scope,
                "acknowledge_irreversible_effects": acknowledge_irreversible_effects,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def execute_recovery(
        self,
        workspace_id: UUID | str,
        target_task_id: UUID | str,
        *,
        scope: str = "full",
        acknowledge_irreversible_effects: bool = False,
        skip_conflicted_files: bool = False,
        run_saga_compensations: bool = False,
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/workspaces/{workspace_id}/recover/revert",
            json={
                "target_task_id": str(target_task_id),
                "scope": scope,
                "acknowledge_irreversible_effects": acknowledge_irreversible_effects,
                "skip_conflicted_files": skip_conflicted_files,
                "run_saga_compensations": run_saga_compensations,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def honest_replay(
        self,
        task_id: UUID | str,
        mode: str = "forensic_inspect",
        *,
        workspace_id: UUID | str | None = None,
        fork_after_step: str | None = None,
        expected_base_tree_sha: str | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"mode": mode}
        if workspace_id is not None:
            payload["workspace_id"] = str(workspace_id)
        if fork_after_step is not None:
            payload["fork_after_step"] = fork_after_step
        if expected_base_tree_sha is not None:
            payload["expected_base_tree_sha"] = expected_base_tree_sha
        resp = self._client.post(f"/v1/tasks/{task_id}/replay/honest", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def register_saga_compensator(
        self,
        tool_id: str,
        compensator_tool_id: str,
        *,
        arg_mapping_json: dict[str, Any] | None = None,
        reversibility_class: str = "compensatable_saga",
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/tools/{tool_id}/compensator",
            json={
                "compensator_tool_id": compensator_tool_id,
                "arg_mapping_json": arg_mapping_json or {},
                "reversibility_class": reversibility_class,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_recovery_executions(
        self, *, workspace_id: UUID | str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if workspace_id is not None:
            params["workspace_id"] = str(workspace_id)
        resp = self._client.get("/v1/recovery/executions", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    # ------------------------------------------------------------------
    # Feature 2 (F2.1–F2.3): Worker Cards, Gatekeeper & Earned Autonomy
    # ------------------------------------------------------------------

    def register_worker_card(
        self,
        *,
        manifest: dict[str, Any] | None = None,
        manifest_yaml: str | None = None,
    ) -> dict[str, Any]:
        body: dict[str, Any] = {}
        if manifest is not None:
            body["manifest"] = manifest
        if manifest_yaml is not None:
            body["manifest_yaml"] = manifest_yaml
        resp = self._client.post("/v1/worker-cards", json=body)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def validate_worker_card(
        self,
        *,
        manifest: dict[str, Any] | None = None,
        manifest_yaml: str | None = None,
    ) -> dict[str, Any]:
        body: dict[str, Any] = {}
        if manifest is not None:
            body["manifest"] = manifest
        if manifest_yaml is not None:
            body["manifest_yaml"] = manifest_yaml
        resp = self._client.post("/v1/worker-cards/validate", json=body)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_worker_cards(
        self, *, slug: str | None = None, status: str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if slug is not None:
            params["slug"] = slug
        if status is not None:
            params["status"] = status
        resp = self._client.get("/v1/worker-cards", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def get_worker_card(self, card_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/worker-cards/{card_id}")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def revoke_worker_card(self, card_id: UUID | str, reason: str) -> dict[str, Any]:
        resp = self._client.post(f"/v1/worker-cards/{card_id}/revoke", json={"reason": reason})
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def get_worker_card_a2a(self, card_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/worker-cards/{card_id}/a2a-card")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def record_verifier_attestation(
        self, task_id: UUID | str, payload: dict[str, Any]
    ) -> dict[str, Any]:
        resp = self._client.post(f"/v1/tasks/{task_id}/verifier-attestations", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_verifier_attestations(self, task_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/tasks/{task_id}/verifier-attestations")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def evaluate_gatekeeper(self, payload: dict[str, Any]) -> dict[str, Any]:
        resp = self._client.post("/v1/gatekeeper/evaluate", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_gatekeeper_tokens(
        self, *, task_id: UUID | str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if task_id is not None:
            params["task_id"] = str(task_id)
        resp = self._client.get("/v1/gatekeeper/tokens", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def get_card_autonomy(
        self,
        card_id: UUID | str,
        *,
        statistical_governance: bool = False,
        min_baseline: int | None = None,
    ) -> dict[str, Any]:
        params: dict[str, Any] = {}
        if statistical_governance:
            params["statistical_governance"] = "true"
        if min_baseline is not None:
            params["min_baseline"] = min_baseline
        resp = self._client.get(f"/v1/worker-cards/{card_id}/autonomy", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def request_trust_promotion(
        self, card_id: UUID | str, payload: dict[str, Any]
    ) -> dict[str, Any]:
        resp = self._client.post(f"/v1/worker-cards/{card_id}/promotions", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_trust_promotions(
        self, *, status: str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if status is not None:
            params["status"] = status
        resp = self._client.get("/v1/autonomy/promotions", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def decide_trust_promotion(
        self, request_id: UUID | str, *, approve: bool, note: str = ""
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/autonomy/promotions/{request_id}/decide",
            json={"approve": approve, "note": note},
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def evaluate_card_drift(
        self, card_id: UUID | str, payload: dict[str, Any] | None = None
    ) -> dict[str, Any]:
        resp = self._client.post(
            f"/v1/worker-cards/{card_id}/evaluate-drift", json=payload or {}
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_card_audit_log(self, card_id: UUID | str) -> dict[str, Any]:
        resp = self._client.get(f"/v1/worker-cards/{card_id}/audit-log")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def create_card_schedule(self, payload: dict[str, Any]) -> dict[str, Any]:
        resp = self._client.post("/v1/schedules", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def list_card_schedules(self) -> dict[str, Any]:
        resp = self._client.get("/v1/schedules")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    def trigger_card_schedule(self, schedule_id: UUID | str) -> dict[str, Any]:
        resp = self._client.post(f"/v1/schedules/{schedule_id}/trigger")
        _raise_for_orbit_error(resp)
        return dict(resp.json())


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
        auto_steer_topics: list[str] | None = None,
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
            auto_steer_topics=auto_steer_topics or [],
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

    async def search_state(
        self,
        query: str,
        *,
        task_id: UUID | None = None,
        attempt_epoch: int | None = None,
        scope_kind: StateScope | str | None = None,
        scope_id: str | UUID | None = None,
        tags: list[str] | None = None,
        limit: int = 10,
        include_snippet: bool = True,
        hydrate_top_k: int | None = None,
        max_hydrated_bytes: int | None = None,
        query_embedding: list[float] | None = None,
        rrf_k: float | None = None,
    ) -> SearchStateResponse:
        payload: dict[str, Any] = {
            "query": query,
            "limit": limit,
            "include_snippet": include_snippet,
        }
        if task_id is not None:
            payload["task_id"] = str(task_id)
        if attempt_epoch is not None:
            payload["attempt_epoch"] = attempt_epoch
        if scope_kind is not None:
            payload["scope_kind"] = (
                scope_kind.value if isinstance(scope_kind, StateScope) else str(scope_kind)
            )
        if scope_id is not None:
            payload["scope_id"] = str(scope_id)
        if tags is not None:
            payload["tags"] = tags
        if hydrate_top_k is not None:
            payload["hydrate_top_k"] = hydrate_top_k
        if max_hydrated_bytes is not None:
            payload["max_hydrated_bytes"] = max_hydrated_bytes
        if query_embedding is not None:
            payload["query_embedding"] = query_embedding
        if rrf_k is not None:
            payload["rrf_k"] = rrf_k
        resp = await self._client.post("/v1/state/search", json=payload)
        _raise_for_orbit_error(resp)
        return SearchStateResponse.model_validate(resp.json())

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
        resp = await self._client.post("/v1/plans", json=payload, timeout=max(self._timeout, 240.0))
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
        resp = await self._client.post(
            f"/v1/plans/{plan_id}/replan",
            json=payload,
            timeout=max(self._timeout, 240.0),
        )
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
        resp = await self._client.post(
            "/v1/verifications/run",
            json=payload,
            timeout=max(self._timeout, 240.0),
        )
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

    async def steer_task(
        self,
        task_id: UUID | str,
        message: str,
        *,
        priority: str | None = None,
        persistent: bool = False,
    ) -> SteeringDirectiveResponse:
        payload: dict[str, Any] = {"message": message, "persistent": persistent}
        if priority is not None:
            payload["priority"] = priority
        resp = await self._client.post(f"/v1/tasks/{task_id}/steer", json=payload)
        _raise_for_orbit_error(resp)
        return SteeringDirectiveResponse.model_validate(resp.json())

    async def clear_steering_directive(
        self, task_id: UUID | str, directive_id: UUID | str
    ) -> ClearSteeringResponse:
        resp = await self._client.delete(f"/v1/tasks/{task_id}/steer/{directive_id}")
        _raise_for_orbit_error(resp)
        return ClearSteeringResponse.model_validate(resp.json())

    async def list_steering(self, task_id: UUID | str) -> ListSteeringResponse:
        resp = await self._client.get(f"/v1/tasks/{task_id}/steering")
        _raise_for_orbit_error(resp)
        return ListSteeringResponse.model_validate(resp.json())

    async def compact_context(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        messages: list[dict[str, Any]],
        *,
        context_window_tokens: int | None = None,
        preserve_recent_turns: int | None = None,
    ) -> CompactContextResponse:
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "messages": messages,
        }
        if context_window_tokens is not None:
            payload["context_window_tokens"] = context_window_tokens
        if preserve_recent_turns is not None:
            payload["preserve_recent_turns"] = preserve_recent_turns
        resp = await self._client.post("/v1/context/compact", json=payload)
        _raise_for_orbit_error(resp)
        return CompactContextResponse.model_validate(resp.json())

    async def search_tools(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        query: str,
        *,
        max_results: int | None = None,
        side_effect_filter: str | None = None,
        include_schemas: bool | None = None,
    ) -> SearchToolsResponse:
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "query": query,
        }
        if max_results is not None:
            payload["max_results"] = max_results
        if side_effect_filter is not None:
            payload["side_effect_filter"] = side_effect_filter
        if include_schemas is not None:
            payload["include_schemas"] = include_schemas
        resp = await self._client.post("/v1/tools/search", json=payload)
        _raise_for_orbit_error(resp)
        return SearchToolsResponse.model_validate(resp.json())

    async def invoke_tool_batch(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        calls: list[BatchToolCall | dict[str, Any]],
        *,
        max_concurrency: int | None = None,
    ) -> InvokeToolBatchResponse:
        serialized = [
            c.model_dump(exclude_none=True) if isinstance(c, BatchToolCall) else c for c in calls
        ]
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "calls": serialized,
        }
        if max_concurrency is not None:
            payload["max_concurrency"] = max_concurrency
        resp = await self._client.post("/v1/tools/batch", json=payload)
        _raise_for_orbit_error(resp)
        return InvokeToolBatchResponse.model_validate(resp.json())

    async def quarantined_extract(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        *,
        untrusted_text: str,
        extraction_goal: str,
        output_schema: dict[str, Any],
        model: str | None = None,
        routing_policy: dict[str, Any] | None = None,
        policy: QuarantinedExtractPolicy | dict[str, Any] | None = None,
    ) -> QuarantinedExtractResponse:
        payload: dict[str, Any] = {
            "task_id": str(task_id),
            "attempt_epoch": attempt_epoch,
            "untrusted_text": untrusted_text,
            "extraction_goal": extraction_goal,
            "output_schema": output_schema,
        }
        if model is not None:
            payload["model"] = model
        if routing_policy is not None:
            payload["routing_policy"] = routing_policy
        if policy is not None:
            payload["policy"] = (
                policy.model_dump(mode="json")
                if isinstance(policy, QuarantinedExtractPolicy)
                else policy
            )
        resp = await self._client.post("/v1/quarantine/extract", json=payload)
        _raise_for_orbit_error(resp)
        return QuarantinedExtractResponse.model_validate(resp.json())

    async def worker_complete(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        output: Any,
        *,
        task_token: str | None = None,
    ) -> TaskResponse:
        headers: dict[str, str] = {}
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
            headers["x-orbit-task-id"] = str(task_id)
            headers["x-orbit-attempt-epoch"] = str(attempt_epoch)
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/worker-complete",
            json={"attempt_epoch": attempt_epoch, "output": output},
            headers=headers,
        )
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    async def worker_fail(
        self,
        task_id: UUID | str,
        attempt_epoch: int,
        error: str,
        *,
        retryable: bool = False,
        task_token: str | None = None,
    ) -> TaskResponse:
        headers: dict[str, str] = {}
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
            headers["x-orbit-task-id"] = str(task_id)
            headers["x-orbit-attempt-epoch"] = str(attempt_epoch)
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/worker-fail",
            json={
                "attempt_epoch": attempt_epoch,
                "error": error,
                "retryable": retryable,
            },
            headers=headers,
        )
        _raise_for_orbit_error(resp)
        return TaskResponse.model_validate(resp.json())

    async def declassify_provenance(
        self,
        task_id: UUID | str,
        value_ref: str,
        sink_tool_name: str,
        reason: str = "",
    ) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/provenance/declassify",
            json={
                "value_ref": value_ref,
                "sink_tool_name": sink_tool_name,
                "reason": reason,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    # ------------------------------------------------------------------
    # Feature 1 (F1.1–F1.3): Workspaces, Quarantine, Receipts & Recovery
    # ------------------------------------------------------------------

    async def register_workspace(
        self,
        name: str,
        root_path: str,
        *,
        project_id: str | None = None,
        enforcement_policy: str = "strict_os_enforced",
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "name": name,
            "root_path": root_path,
            "enforcement_policy": enforcement_policy,
        }
        if project_id is not None:
            payload["project_id"] = project_id
        resp = await self._client.post("/v1/workspaces", json=payload)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_workspaces(self) -> dict[str, Any]:
        resp = await self._client.get("/v1/workspaces")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_workspace_files(self, workspace_id: UUID | str) -> dict[str, Any]:
        resp = await self._client.get(f"/v1/workspaces/{workspace_id}/files")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_workspace_leases(self, workspace_id: UUID | str) -> dict[str, Any]:
        resp = await self._client.get(f"/v1/workspaces/{workspace_id}/leases")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def workspace_read(
        self,
        workspace_id: UUID | str,
        rel_path: str,
        *,
        task_id: UUID | str | None = None,
        attempt_epoch: int | None = None,
        task_token: str | None = None,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {}
        if task_id is not None:
            headers["x-orbit-task-id"] = str(task_id)
        if attempt_epoch is not None:
            headers["x-orbit-attempt-epoch"] = str(attempt_epoch)
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
        payload: dict[str, Any] = {"rel_path": rel_path}
        if attempt_epoch is not None:
            payload["attempt_epoch"] = attempt_epoch
        resp = await self._client.post(
            f"/v1/workspaces/{workspace_id}/read", json=payload, headers=headers
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def workspace_commit(
        self,
        workspace_id: UUID | str,
        ops: list[dict[str, Any]],
        *,
        task_id: UUID | str,
        attempt_epoch: int,
        sandbox_enforcement_tier: str = "unenforced_dev",
        base_tree_sha: str | None = None,
        post_tree_sha: str | None = None,
        diff_text: str | None = None,
        reservation_ttl_secs: int | None = 15,
        task_token: str | None = None,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {
            "x-orbit-task-id": str(task_id),
            "x-orbit-attempt-epoch": str(attempt_epoch),
        }
        if task_token:
            headers["Authorization"] = f"Bearer {task_token}"
        payload: dict[str, Any] = {
            "attempt_epoch": attempt_epoch,
            "sandbox_enforcement_tier": sandbox_enforcement_tier,
            "ops": ops,
        }
        if base_tree_sha is not None:
            payload["base_tree_sha"] = base_tree_sha
        if post_tree_sha is not None:
            payload["post_tree_sha"] = post_tree_sha
        if diff_text is not None:
            payload["diff_text"] = diff_text
        if reservation_ttl_secs is not None:
            payload["reservation_ttl_secs"] = reservation_ttl_secs
        resp = await self._client.post(
            f"/v1/workspaces/{workspace_id}/commit", json=payload, headers=headers
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def quarantine_task(self, task_id: UUID | str, reason: str) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/quarantine", json={"reason": reason}
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def clear_task_quarantine(self, task_id: UUID | str) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/quarantine/clear", json={}
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def mint_receipt(
        self, task_id: UUID | str, **payload: Any
    ) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/receipts", json=payload
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_receipts(
        self, *, task_id: UUID | str | None = None
    ) -> dict[str, Any]:
        params = {"task_id": str(task_id)} if task_id is not None else None
        resp = await self._client.get("/v1/receipts", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def get_receipt(self, receipt_id: UUID | str) -> dict[str, Any]:
        resp = await self._client.get(f"/v1/receipts/{receipt_id}")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def verify_receipt(
        self, receipt_id: UUID | str, *, strict_reject_revoked: bool = False
    ) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/receipts/{receipt_id}/verify",
            json={"strict_reject_revoked": strict_reject_revoked},
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_receipt_keys(self) -> dict[str, Any]:
        resp = await self._client.get("/v1/keys/receipts")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def rotate_receipt_key(self) -> dict[str, Any]:
        resp = await self._client.post("/v1/keys/receipts/rotate")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def revoke_receipt_key(self, kid: str, reason: str) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/keys/receipts/{kid}/revoke", json={"reason": reason}
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_action_outcome_evidence(
        self, *, task_id: UUID | str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if task_id is not None:
            params["task_id"] = str(task_id)
        resp = await self._client.get("/v1/evidence/action-outcomes", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def preview_recovery(
        self,
        workspace_id: UUID | str,
        target_task_id: UUID | str,
        *,
        scope: str = "full",
        acknowledge_irreversible_effects: bool = False,
    ) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/workspaces/{workspace_id}/recover/preview",
            json={
                "target_task_id": str(target_task_id),
                "scope": scope,
                "acknowledge_irreversible_effects": acknowledge_irreversible_effects,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def execute_recovery(
        self,
        workspace_id: UUID | str,
        target_task_id: UUID | str,
        *,
        scope: str = "full",
        acknowledge_irreversible_effects: bool = False,
        skip_conflicted_files: bool = False,
        run_saga_compensations: bool = False,
    ) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/workspaces/{workspace_id}/recover/revert",
            json={
                "target_task_id": str(target_task_id),
                "scope": scope,
                "acknowledge_irreversible_effects": acknowledge_irreversible_effects,
                "skip_conflicted_files": skip_conflicted_files,
                "run_saga_compensations": run_saga_compensations,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def honest_replay(
        self,
        task_id: UUID | str,
        mode: str = "forensic_inspect",
        *,
        workspace_id: UUID | str | None = None,
        fork_after_step: str | None = None,
        expected_base_tree_sha: str | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"mode": mode}
        if workspace_id is not None:
            payload["workspace_id"] = str(workspace_id)
        if fork_after_step is not None:
            payload["fork_after_step"] = fork_after_step
        if expected_base_tree_sha is not None:
            payload["expected_base_tree_sha"] = expected_base_tree_sha
        resp = await self._client.post(
            f"/v1/tasks/{task_id}/replay/honest", json=payload
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def register_saga_compensator(
        self,
        tool_id: str,
        compensator_tool_id: str,
        *,
        arg_mapping_json: dict[str, Any] | None = None,
        reversibility_class: str = "compensatable_saga",
    ) -> dict[str, Any]:
        resp = await self._client.post(
            f"/v1/tools/{tool_id}/compensator",
            json={
                "compensator_tool_id": compensator_tool_id,
                "arg_mapping_json": arg_mapping_json or {},
                "reversibility_class": reversibility_class,
            },
        )
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_recovery_executions(
        self, *, workspace_id: UUID | str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if workspace_id is not None:
            params["workspace_id"] = str(workspace_id)
        resp = await self._client.get("/v1/recovery/executions", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def register_worker_card(
        self,
        *,
        manifest: dict[str, Any] | None = None,
        manifest_yaml: str | None = None,
    ) -> dict[str, Any]:
        body: dict[str, Any] = {}
        if manifest is not None:
            body["manifest"] = manifest
        if manifest_yaml is not None:
            body["manifest_yaml"] = manifest_yaml
        resp = await self._client.post("/v1/worker-cards", json=body)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_worker_cards(
        self, *, slug: str | None = None, status: str | None = None, limit: int = 100
    ) -> dict[str, Any]:
        params: dict[str, Any] = {"limit": limit}
        if slug is not None:
            params["slug"] = slug
        if status is not None:
            params["status"] = status
        resp = await self._client.get("/v1/worker-cards", params=params)
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def get_card_autonomy(self, card_id: UUID | str) -> dict[str, Any]:
        resp = await self._client.get(f"/v1/worker-cards/{card_id}/autonomy")
        _raise_for_orbit_error(resp)
        return dict(resp.json())

    async def list_card_schedules(self) -> dict[str, Any]:
        resp = await self._client.get("/v1/schedules")
        _raise_for_orbit_error(resp)
        return dict(resp.json())
