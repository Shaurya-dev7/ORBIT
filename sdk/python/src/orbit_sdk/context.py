"""Developer-facing `TaskContext` for Python agents (steps & protected effects)."""

from __future__ import annotations

import hashlib
import json
import os
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from typing import Any, TypeVar
from uuid import UUID, uuid4

import httpx

from orbit_sdk.errors import (
    CheckpointError,
    OrbitError,
    ReplayDivergenceError,
    ReplayNetworkForbiddenError,
    ReplayRecordingMissingError,
    error_from_api,
)
from orbit_sdk.ipc import PROTOCOL_VERSION, IpcClient
from orbit_sdk.models import (
    ApiErrorResponse,
    BarrierTimeoutPolicy,
    BatchToolCall,
    BudgetLimits,
    CapabilityGrantDto,
    CheckpointDto,
    CheckpointKind,
    CompactContextResponse,
    ConflictPolicy,
    EffectOutcomeKind,
    ExecutionMode,
    InvokeToolBatchResponse,
    IpcEnvelope,
    LeaseResponse,
    MailboxMessageResponse,
    PayloadRefInline,
    PublishTopicResponse,
    QuarantinedExtractPolicy,
    QuarantinedExtractResponse,
    ReceiveMailboxResponse,
    SearchStateResponse,
    SearchToolsResponse,
    StateAcl,
    StateEntryResponse,
    StateScope,
    StateTxResponse,
    TaskPriority,
    TaskResponse,
    TopicSubscriptionDto,
)

T = TypeVar("T")


def _worker_auth_headers(task_token: str | None = None) -> dict[str, str]:
    token = (
        task_token
        or os.environ.get("ORBIT_TASK_TOKEN")
        or os.environ.get("ORBIT_WORKER_TOKEN")
        or os.environ.get("ORBIT_API_KEY")
        or ""
    ).strip()
    return {"Authorization": f"Bearer {token}"} if token else {}


class YieldForSync(BaseException):  # noqa: N818 - internal control-flow exception
    """Internal control-flow signal when a task enters `WAITING_SYNC` and frees its slot."""

    def __init__(self, barrier_id: UUID) -> None:
        self.barrier_id = barrier_id
        super().__init__(f"task yielded for barrier {barrier_id}")


class TaskContext:
    """Execution context passed to Python agent entrypoints by `worker_runner`."""

    def __init__(
        self,
        *,
        ipc: IpcClient,
        task_id: UUID,
        attempt_epoch: int,
        task_input: Any,
        checkpoints: list[CheckpointDto] | None = None,
        execution_mode: ExecutionMode = ExecutionMode.LIVE,
        fork_after_step: str | None = None,
        traceparent: str | None = None,
        dependency_outputs: dict[str, Any] | None = None,
        barrier_results: dict[str, Any] | None = None,
        task_token: str | None = None,
        http_client: httpx.Client | None = None,
    ) -> None:
        self._ipc = ipc
        self._http = http_client
        self._task_token = task_token
        self.task_id = task_id
        self.attempt_epoch = attempt_epoch
        self.input = task_input
        self.execution_mode = execution_mode
        self.fork_after_step = fork_after_step
        self.traceparent = traceparent
        self.dependency_outputs: dict[str, Any] = dependency_outputs or {}
        self.barrier_results: dict[str, Any] = barrier_results or {}
        self.checkpoints: dict[str, CheckpointDto] = {
            cp.step_key: cp for cp in (checkpoints or [])
        }
        # Local counter so tests/demos can observe whether a step actually executed or replayed
        self.executed_steps: list[str] = []

    @property
    def parent_handoff(self) -> dict[str, Any] | None:
        """Auto-injected upstream DAG parent handoff bundle (`_orbit_handoff`), if present."""
        if isinstance(self.input, dict):
            handoff = self.input.get("_orbit_handoff")
            if isinstance(handoff, dict):
                return handoff
        return None

    def _make_envelope(self, payload: dict[str, Any]) -> IpcEnvelope:
        req_id = uuid4()
        return IpcEnvelope(
            protocol_version=PROTOCOL_VERSION,
            request_id=req_id,
            correlation_id=req_id,
            task_id=self.task_id,
            attempt_epoch=self.attempt_epoch,
            traceparent=self.traceparent,
            sent_at=datetime.now(UTC),
            payload=payload,
        )

    def step(
        self,
        step_key: str,
        fn: Callable[[], T],
        *,
        request_payload: Any = None,
    ) -> T:
        """Executes `fn()` once and commits a durable checkpoint, or replays prior output."""
        req_digest: str | None = None
        if request_payload is not None:
            req_bytes = json.dumps(
                request_payload, separators=(",", ":"), sort_keys=True
            ).encode("utf-8")
            req_digest = hashlib.sha256(req_bytes).hexdigest()

        if step_key in self.checkpoints:
            cp = self.checkpoints[step_key]
            if isinstance(cp.payload_ref, PayloadRefInline):
                observed_digest = hashlib.sha256(
                    cp.payload_ref.body.encode("utf-8")
                ).hexdigest()
                if observed_digest != cp.payload_digest:
                    raise CheckpointError(
                        code="CHECKPOINT_CORRUPT",
                        message=f"checkpoint digest mismatch for step {step_key}",
                        retryable=False,
                    )
                if (
                    req_digest is not None
                    and cp.request_digest is not None
                    and req_digest != cp.request_digest
                ):
                    raise ReplayDivergenceError(
                        code="REPLAY_DIVERGENCE",
                        message=f"step {step_key} input digest diverged from recording",
                        retryable=False,
                    )
                return json.loads(cp.payload_ref.body)  # type: ignore[no-any-return]

        if self.execution_mode == ExecutionMode.RECORDED_REPLAY:
            raise ReplayRecordingMissingError(
                code="REPLAY_RECORDING_MISSING",
                message=f"no recorded checkpoint for step {step_key} in recorded_replay mode",
                retryable=False,
            )

        result = fn()
        self.executed_steps.append(step_key)

        body_str = json.dumps(result, separators=(",", ":"), sort_keys=True)
        digest = hashlib.sha256(body_str.encode("utf-8")).hexdigest()
        payload_ref = PayloadRefInline(media_type="application/json", body=body_str)

        commit_payload: dict[str, Any] = {
            "type": "checkpoint_commit",
            "step_key": step_key,
            "schema_version": 1,
            "kind": CheckpointKind.STEP.value,
            "payload_ref": payload_ref.model_dump(mode="json"),
            "payload_digest": digest,
            "cost_nano_usd": 0,
        }
        if req_digest is not None:
            commit_payload["request_digest"] = req_digest

        env = self._make_envelope(commit_payload)
        self._ipc.request(env)

        self.checkpoints[step_key] = CheckpointDto(
            task_id=self.task_id,
            step_key=step_key,
            attempt_epoch=self.attempt_epoch,
            schema_version=1,
            kind=CheckpointKind.STEP,
            payload_ref=payload_ref,
            payload_digest=digest,
            request_digest=req_digest,
            cost_nano_usd=0,
            created_at=datetime.now(UTC),
        )
        return result

    def effect(
        self,
        idempotency_key: str,
        capability: dict[str, Any],
        fn: Callable[[], T],
        request_payload: Any = None,
    ) -> T:
        """Guards an external side effect via `EffectBegin` -> `fn()` -> `EffectComplete`."""
        if self.execution_mode == ExecutionMode.RECORDED_REPLAY:
            raise ReplayNetworkForbiddenError(
                code="REPLAY_NETWORK_FORBIDDEN",
                message="external side effects are forbidden in recorded_replay mode",
                retryable=False,
            )
        effect_id = uuid4()
        req_bytes = json.dumps(
            request_payload if request_payload is not None else {},
            separators=(",", ":"),
            sort_keys=True,
        ).encode("utf-8")
        req_digest = hashlib.sha256(req_bytes).hexdigest()

        begin_env = self._make_envelope(
            {
                "type": "effect_begin",
                "effect_id": str(effect_id),
                "capability": capability,
                "idempotency_key": idempotency_key,
                "request_digest": req_digest,
            }
        )
        self._ipc.request(begin_env)

        try:
            result = fn()
        except Exception:
            fail_env = self._make_envelope(
                {
                    "type": "effect_complete",
                    "effect_id": str(effect_id),
                    "outcome": EffectOutcomeKind.FAILED_SAFE.value,
                }
            )
            self._ipc.request(fail_env)
            raise

        receipt_str = json.dumps(result, separators=(",", ":"), sort_keys=True)
        complete_env = self._make_envelope(
            {
                "type": "effect_complete",
                "effect_id": str(effect_id),
                "outcome": EffectOutcomeKind.SUCCEEDED.value,
                "receipt_ref": PayloadRefInline(
                    media_type="application/json", body=receipt_str
                ).model_dump(mode="json"),
            }
        )
        self._ipc.request(complete_env)
        return result

    def llm(
        self,
        step_key: str,
        model: str,
        messages: list[dict[str, Any]],
        *,
        max_tokens: int = 256,
        temperature: float | None = None,
        tools: list[dict[str, Any]] | None = None,
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        chat_template_kwargs: dict[str, Any] | None = None,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Calls ORBIT's mandatory LLM Syscall Gateway (`$0` replay on recovery)."""
        base = (gateway_url or os.environ.get("ORBIT_GATEWAY_URL", "")).rstrip("/")
        if not base:
            raise OrbitError(
                code="GATEWAY_UNCONFIGURED",
                message="ORBIT_GATEWAY_URL is not set",
                retryable=False,
            )

        headers = {
            "X-Orbit-Task-Id": str(self.task_id),
            "X-Orbit-Attempt-Epoch": str(self.attempt_epoch),
            "X-Orbit-Step-Key": step_key,
            **_worker_auth_headers(self._task_token),
        }
        if self.traceparent:
            headers["traceparent"] = self.traceparent
        body: dict[str, Any] = {
            "model": model,
            "messages": messages,
            "max_tokens": max_tokens,
        }
        if temperature is not None:
            body["temperature"] = temperature
        if tools is not None:
            body["tools"] = tools
        if routing_policy is not None:
            body["routing_policy"] = routing_policy
        if cache_policy is not None:
            body["cache_policy"] = cache_policy
        if chat_template_kwargs is not None:
            body["chat_template_kwargs"] = chat_template_kwargs
        timeout_s = max(
            float(os.environ.get("ORBIT_HTTP_CLIENT_TIMEOUT_SECS", "240.0")),
            float(os.environ.get("ORBIT_LLM_TIMEOUT_MS", "120000")) / 1000.0 + 60.0,
        )
        poster = self._http.post if self._http is not None else httpx.post
        resp = poster(
            f"{base}/v1/llm/chat/completions",
            headers=headers,
            json=body,
            timeout=timeout_s,
        )
        if not resp.is_success:
            try:
                api_err = ApiErrorResponse.model_validate(resp.json())
                raise error_from_api(api_err)
            except OrbitError:
                raise
            except Exception as exc:
                raise OrbitError(
                    code=f"HTTP_{resp.status_code}",
                    message=resp.text,
                    retryable=resp.status_code >= 500 or resp.status_code == 429,
                ) from exc
        return resp.json()

    def tool(
        self,
        step_key: str,
        tool_name: str,
        arguments: dict[str, Any] | None = None,
        *,
        idempotency_key: str | None = None,
        observed_definition_digest: str | None = None,
        approved_taint_override: bool = False,
        release_token: str | None = None,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Invokes an external tool/MCP syscall through ORBIT's mandatory Tool Gateway."""
        base = (gateway_url or os.environ.get("ORBIT_GATEWAY_URL", "")).rstrip("/")
        if not base:
            raise OrbitError(
                code="GATEWAY_UNCONFIGURED",
                message="ORBIT_GATEWAY_URL is not set",
                retryable=False,
            )

        headers = {
            "X-Orbit-Task-Id": str(self.task_id),
            "X-Orbit-Attempt-Epoch": str(self.attempt_epoch),
            **_worker_auth_headers(self._task_token),
        }
        if release_token is not None:
            headers["X-Orbit-Release-Token"] = release_token
        if self.traceparent:
            headers["traceparent"] = self.traceparent
        payload: dict[str, Any] = {
            "tool_name": tool_name,
            "step_key": step_key,
            "arguments": arguments if arguments is not None else {},
            "approved_taint_override": approved_taint_override,
        }
        if release_token is not None:
            payload["release_token"] = release_token
        if idempotency_key is not None:
            payload["idempotency_key"] = idempotency_key
        if observed_definition_digest is not None:
            payload["observed_definition_digest"] = observed_definition_digest

        poster = self._http.post if self._http is not None else httpx.post
        resp = poster(
            f"{base}/v1/tools/invoke",
            headers=headers,
            json=payload,
            timeout=30.0,
        )
        if not resp.is_success:
            try:
                api_err = ApiErrorResponse.model_validate(resp.json())
                raise error_from_api(api_err)
            except OrbitError:
                raise
            except Exception as exc:
                raise OrbitError(
                    code=f"HTTP_{resp.status_code}",
                    message=resp.text,
                    retryable=resp.status_code >= 500 or resp.status_code == 429,
                ) from exc
        return resp.json()

    def _post_gateway_json(
        self, path: str, payload: dict[str, Any], gateway_url: str | None = None
    ) -> dict[str, Any]:
        base = (gateway_url or os.environ.get("ORBIT_GATEWAY_URL", "")).rstrip("/")
        if not base:
            raise OrbitError(
                code="GATEWAY_UNCONFIGURED",
                message="ORBIT_GATEWAY_URL is not set",
                retryable=False,
            )
        headers: dict[str, str] = {**_worker_auth_headers(self._task_token)}
        if self.traceparent:
            headers["traceparent"] = self.traceparent
        poster = self._http.post if self._http is not None else httpx.post
        resp = poster(f"{base}{path}", headers=headers, json=payload, timeout=60.0)
        if not resp.is_success:
            try:
                api_err = ApiErrorResponse.model_validate(resp.json())
                raise error_from_api(api_err)
            except OrbitError:
                raise
            except Exception as exc:
                raise OrbitError(
                    code=f"HTTP_{resp.status_code}",
                    message=resp.text,
                    retryable=resp.status_code >= 500 or resp.status_code == 429,
                ) from exc
        return resp.json()

    def compact_context(
        self,
        messages: list[dict[str, Any]],
        *,
        context_window_tokens: int | None = None,
        preserve_recent_turns: int | None = None,
        gateway_url: str | None = None,
    ) -> CompactContextResponse:
        """Reversibly compacts oversized middle turns via ORBIT's ArtifactStore."""
        payload: dict[str, Any] = {
            "task_id": str(self.task_id),
            "attempt_epoch": self.attempt_epoch,
            "messages": messages,
        }
        if context_window_tokens is not None:
            payload["context_window_tokens"] = context_window_tokens
        if preserve_recent_turns is not None:
            payload["preserve_recent_turns"] = preserve_recent_turns
        return CompactContextResponse.model_validate(
            self._post_gateway_json("/v1/context/compact", payload, gateway_url)
        )

    def search_tools(
        self,
        query: str,
        *,
        max_results: int = 10,
        side_effect_filter: str | None = None,
        include_schemas: bool = True,
        gateway_url: str | None = None,
    ) -> SearchToolsResponse:
        """Searches tools authorized for this task using capability-filtered BM25."""
        payload: dict[str, Any] = {
            "task_id": str(self.task_id),
            "attempt_epoch": self.attempt_epoch,
            "query": query,
            "max_results": max_results,
            "include_schemas": include_schemas,
        }
        if side_effect_filter is not None:
            payload["side_effect_filter"] = side_effect_filter
        return SearchToolsResponse.model_validate(
            self._post_gateway_json("/v1/tools/search", payload, gateway_url)
        )

    def tool_batch(
        self,
        calls: list[BatchToolCall | dict[str, Any]],
        *,
        max_concurrency: int | None = None,
        gateway_url: str | None = None,
    ) -> InvokeToolBatchResponse:
        """Executes a validated batch of read-only tools concurrently (`INV-05`)."""
        serialized = [
            c.model_dump(exclude_none=True) if isinstance(c, BatchToolCall) else c for c in calls
        ]
        payload: dict[str, Any] = {
            "task_id": str(self.task_id),
            "attempt_epoch": self.attempt_epoch,
            "calls": serialized,
        }
        if max_concurrency is not None:
            payload["max_concurrency"] = max_concurrency
        return InvokeToolBatchResponse.model_validate(
            self._post_gateway_json("/v1/tools/batch", payload, gateway_url)
        )  # type: ignore[no-any-return]

    def spawn_child(
        self,
        step_key: str,
        *,
        agent_id: UUID,
        agent_version: str = "1.0.0",
        input_data: Any = None,
        capabilities: list[CapabilityGrantDto | dict[str, Any]] | None = None,
        priority: TaskPriority = TaskPriority.NORMAL,
        budget_override: BudgetLimits | None = None,
        deadline_at: datetime | None = None,
        required_tags: list[str] | None = None,
        gateway_url: str | None = None,
    ) -> UUID:
        """Idempotently spawns an attenuated child task and checkpoints its `child_task_id`."""
        cp_key = f"__child:{step_key}"

        def _do_spawn() -> dict[str, str]:
            base = (gateway_url or os.environ.get("ORBIT_GATEWAY_URL", "")).rstrip("/")
            if not base:
                raise OrbitError(
                    code="GATEWAY_UNCONFIGURED",
                    message="ORBIT_GATEWAY_URL is not set",
                    retryable=False,
                )
            headers = {
                "X-Orbit-Task-Id": str(self.task_id),
                "X-Orbit-Attempt-Epoch": str(self.attempt_epoch),
                **_worker_auth_headers(self._task_token),
            }
            if self.traceparent:
                headers["traceparent"] = self.traceparent
            parsed_caps: list[dict[str, Any]] = []
            for c in capabilities or []:
                if isinstance(c, CapabilityGrantDto):
                    parsed_caps.append(c.model_dump(mode="json"))
                else:
                    parsed_caps.append(c)

            payload: dict[str, Any] = {
                "agent_id": str(agent_id),
                "agent_version": agent_version,
                "idempotency_key": f"child-{self.task_id}-{step_key}",
                "priority": priority.value,
                "input": input_data if input_data is not None else {},
                "requested_capabilities": parsed_caps,
                "required_tags": required_tags or [],
            }
            if budget_override is not None:
                payload["budget_override"] = budget_override.model_dump(
                    mode="json", exclude_none=True
                )
            if deadline_at is not None:
                payload["deadline_at"] = deadline_at.isoformat()

            poster = self._http.post if self._http is not None else httpx.post
            resp = poster(
                f"{base}/v1/tasks/{self.task_id}/children",
                headers=headers,
                json=payload,
                timeout=30.0,
            )
            if not resp.is_success:
                try:
                    api_err = ApiErrorResponse.model_validate(resp.json())
                    raise error_from_api(api_err)
                except OrbitError:
                    raise
                except Exception as exc:
                    raise OrbitError(
                        code=f"HTTP_{resp.status_code}",
                        message=resp.text,
                        retryable=resp.status_code >= 500 or resp.status_code == 429,
                    ) from exc
            task_dto = TaskResponse.model_validate(resp.json())
            return {"child_task_id": str(task_dto.task_id)}

        rec = self.step(cp_key, _do_spawn)
        return UUID(rec["child_task_id"])

    def wait_barrier(
        self,
        barrier_key: str,
        watched_task_ids: list[UUID],
        *,
        quorum: int | None = None,
        timeout_seconds: float | None = None,
        on_timeout: BarrierTimeoutPolicy | str = BarrierTimeoutPolicy.FAIL,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Waits on a quorum barrier, yielding the worker slot via `WAITING_SYNC` until ready."""
        if barrier_key in self.barrier_results:
            return self.barrier_results[barrier_key]  # type: ignore[no-any-return]

        base = (gateway_url or os.environ.get("ORBIT_GATEWAY_URL", "")).rstrip("/")
        if not base:
            raise OrbitError(
                code="GATEWAY_UNCONFIGURED",
                message="ORBIT_GATEWAY_URL is not set",
                retryable=False,
            )
        headers = {
            "X-Orbit-Task-Id": str(self.task_id),
            "X-Orbit-Attempt-Epoch": str(self.attempt_epoch),
            **_worker_auth_headers(self._task_token),
        }
        if self.traceparent:
            headers["traceparent"] = self.traceparent

        policy_val = (
            on_timeout.value
            if isinstance(on_timeout, BarrierTimeoutPolicy)
            else str(on_timeout)
        )
        body: dict[str, Any] = {
            "barrier_key": barrier_key,
            "watched_task_ids": [str(t) for t in watched_task_ids],
            "quorum_count": quorum if quorum is not None else len(watched_task_ids),
            "on_timeout": policy_val,
        }
        if timeout_seconds is not None:
            body["timeout_at"] = (
                datetime.now(UTC) + timedelta(seconds=timeout_seconds)
            ).isoformat()

        poster = self._http.post if self._http is not None else httpx.post
        resp = poster(
            f"{base}/v1/barriers",
            headers=headers,
            json=body,
            timeout=30.0,
        )
        if not resp.is_success:
            try:
                api_err = ApiErrorResponse.model_validate(resp.json())
                raise error_from_api(api_err)
            except OrbitError:
                raise
            except Exception as exc:
                raise OrbitError(
                    code=f"HTTP_{resp.status_code}",
                    message=resp.text,
                    retryable=resp.status_code >= 500 or resp.status_code == 429,
                ) from exc

        data = resp.json()
        if data.get("status") != "waiting":
            return data.get("result") or data  # type: ignore[no-any-return]

        barrier_id = UUID(str(data["barrier_id"]))
        sync_env = self._make_envelope(
            {
                "type": "task_wait_sync",
                "task_id": str(self.task_id),
                "attempt_epoch": self.attempt_epoch,
                "barrier_id": str(barrier_id),
            }
        )
        self._ipc.request(sync_env)
        raise YieldForSync(barrier_id)

    def _gateway_request(
        self,
        method: str,
        path: str,
        *,
        json_body: Any | None = None,
        extra_headers: dict[str, str] | None = None,
        gateway_url: str | None = None,
    ) -> httpx.Response:
        base = (gateway_url or os.environ.get("ORBIT_GATEWAY_URL", "")).rstrip("/")
        if not base:
            raise OrbitError(
                code="GATEWAY_UNCONFIGURED",
                message="ORBIT_GATEWAY_URL is not set",
                retryable=False,
            )
        headers = {
            "X-Orbit-Task-Id": str(self.task_id),
            "X-Orbit-Attempt-Epoch": str(self.attempt_epoch),
            **_worker_auth_headers(self._task_token),
        }
        if self.traceparent:
            headers["traceparent"] = self.traceparent
        if extra_headers:
            headers.update(extra_headers)
        client = self._http if self._http is not None else httpx
        resp = client.request(
            method,
            f"{base}{path}",
            headers=headers,
            json=json_body,
            timeout=30.0,
        )
        if not resp.is_success:
            try:
                api_err = ApiErrorResponse.model_validate(resp.json())
                raise error_from_api(api_err)
            except OrbitError:
                raise
            except Exception as exc:
                raise OrbitError(
                    code=f"HTTP_{resp.status_code}",
                    message=resp.text,
                    retryable=resp.status_code >= 500 or resp.status_code == 429,
                ) from exc
        return resp

    def state_read(
        self,
        scope: StateScope | str,
        scope_id: str | UUID,
        key: str,
        *,
        gateway_url: str | None = None,
    ) -> StateEntryResponse:
        """Reads a versioned shared blackboard key (propagating taint onto the reader task)."""
        scope_val = scope.value if isinstance(scope, StateScope) else str(scope)
        resp = self._gateway_request(
            "GET",
            f"/v1/state/{scope_val}/{scope_id}/{key}",
            gateway_url=gateway_url,
        )
        return StateEntryResponse.model_validate(resp.json())

    def state_write(
        self,
        scope: StateScope | str,
        scope_id: str | UUID,
        key: str,
        value: Any,
        *,
        expected_version: int = 0,
        conflict_policy: ConflictPolicy | str | None = None,
        acl: StateAcl | dict[str, Any] | None = None,
        base_value: Any | None = None,
        ttl_seconds: int | None = None,
        summary: str | None = None,
        tags: list[str] | None = None,
        embedding: list[float] | None = None,
        embedding_model: str | None = None,
        gateway_url: str | None = None,
    ) -> StateEntryResponse:
        """Writes a versioned shared blackboard key with CAS / conflict policy enforcement."""
        scope_val = scope.value if isinstance(scope, StateScope) else str(scope)
        payload: dict[str, Any] = {
            "value": value,
            "expected_version": expected_version,
        }
        if conflict_policy is not None:
            payload["conflict_policy"] = (
                conflict_policy.value
                if isinstance(conflict_policy, ConflictPolicy)
                else str(conflict_policy)
            )
        if acl is not None:
            payload["acl"] = (
                acl.model_dump(mode="json") if isinstance(acl, StateAcl) else acl
            )
        if base_value is not None:
            payload["base_value"] = base_value
        if ttl_seconds is not None:
            payload["ttl_seconds"] = ttl_seconds
        if summary is not None:
            payload["summary"] = summary
        if tags is not None:
            payload["tags"] = tags
        if embedding is not None:
            payload["embedding"] = embedding
        if embedding_model is not None:
            payload["embedding_model"] = embedding_model
        resp = self._gateway_request(
            "PUT",
            f"/v1/state/{scope_val}/{scope_id}/{key}",
            json_body=payload,
            gateway_url=gateway_url,
        )
        return StateEntryResponse.model_validate(resp.json())

    def state_search(
        self,
        query: str,
        *,
        scope_kind: StateScope | str | None = None,
        scope_id: str | UUID | None = None,
        tags: list[str] | None = None,
        limit: int = 10,
        include_snippet: bool = True,
        hydrate_top_k: int | None = None,
        max_hydrated_bytes: int | None = None,
        query_embedding: list[float] | None = None,
        rrf_k: float | None = None,
        gateway_url: str | None = None,
    ) -> SearchStateResponse:
        """Search shared blackboard entries with 1-level or 1-RTT 2-level hydration."""
        payload: dict[str, Any] = {
            "task_id": str(self.task_id),
            "attempt_epoch": self.attempt_epoch,
            "query": query,
            "limit": limit,
            "include_snippet": include_snippet,
        }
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
        resp = self._gateway_request(
            "POST",
            "/v1/state/search",
            json_body=payload,
            gateway_url=gateway_url,
        )
        return SearchStateResponse.model_validate(resp.json())

    def state_delete(
        self,
        scope: StateScope | str,
        scope_id: str | UUID,
        key: str,
        *,
        expected_version: int | None = None,
        gateway_url: str | None = None,
    ) -> None:
        """Deletes a versioned shared blackboard key."""
        scope_val = scope.value if isinstance(scope, StateScope) else str(scope)
        body = {"expected_version": expected_version} if expected_version is not None else None
        self._gateway_request(
            "DELETE",
            f"/v1/state/{scope_val}/{scope_id}/{key}",
            json_body=body,
            gateway_url=gateway_url,
        )

    def state_tx(
        self,
        operations: list[dict[str, Any]],
        *,
        gateway_url: str | None = None,
    ) -> StateTxResponse:
        """Atomically commits multi-key Put/Delete blackboard operations."""
        normalized_ops: list[dict[str, Any]] = []
        for op in operations:
            item = dict(op)
            if isinstance(item.get("scope"), StateScope):
                item["scope"] = item["scope"].value
            if "scope_id" in item:
                item["scope_id"] = str(item["scope_id"])
            if isinstance(item.get("conflict_policy"), ConflictPolicy):
                item["conflict_policy"] = item["conflict_policy"].value
            if isinstance(item.get("acl"), StateAcl):
                item["acl"] = item["acl"].model_dump(mode="json")
            normalized_ops.append(item)
        resp = self._gateway_request(
            "POST",
            "/v1/state/tx",
            json_body={"operations": normalized_ops},
            gateway_url=gateway_url,
        )
        return StateTxResponse.model_validate(resp.json())

    def acquire_lease(
        self,
        resource_key: str,
        *,
        ttl_seconds: int = 30,
        gateway_url: str | None = None,
    ) -> LeaseResponse:
        """Acquires an exclusive TTL resource lease."""
        resp = self._gateway_request(
            "POST",
            "/v1/leases/acquire",
            json_body={"resource_key": resource_key, "ttl_seconds": ttl_seconds},
            gateway_url=gateway_url,
        )
        return LeaseResponse.model_validate(resp.json())

    def renew_lease(
        self,
        resource_key: str,
        *,
        ttl_seconds: int = 30,
        gateway_url: str | None = None,
    ) -> LeaseResponse:
        """Renews an active TTL resource lease held by this `(task_id, attempt_epoch)`."""
        resp = self._gateway_request(
            "POST",
            "/v1/leases/renew",
            json_body={"resource_key": resource_key, "ttl_seconds": ttl_seconds},
            gateway_url=gateway_url,
        )
        return LeaseResponse.model_validate(resp.json())

    def release_lease(
        self,
        resource_key: str,
        *,
        gateway_url: str | None = None,
    ) -> None:
        """Releases an active TTL resource lease held by this `(task_id, attempt_epoch)`."""
        self._gateway_request(
            "POST",
            "/v1/leases/release",
            json_body={"resource_key": resource_key},
            gateway_url=gateway_url,
        )

    def send_message(
        self,
        recipient_mailbox: str,
        message_type: str,
        payload: Any,
        *,
        schema: dict[str, Any] | None = None,
        schema_version: int = 1,
        ttl_seconds: int = 60,
        max_deliveries: int = 3,
        idempotency_key: str | None = None,
        gateway_url: str | None = None,
    ) -> MailboxMessageResponse:
        """Sends a typed direct message to a recipient mailbox."""
        body: dict[str, Any] = {
            "recipient_mailbox": recipient_mailbox,
            "message_type": message_type,
            "schema_version": schema_version,
            "payload": payload,
            "ttl_seconds": ttl_seconds,
            "max_deliveries": max_deliveries,
        }
        if schema is not None:
            body["payload_schema"] = schema
        if idempotency_key is not None:
            body["idempotency_key"] = idempotency_key
        resp = self._gateway_request(
            "POST",
            "/v1/messages/send",
            json_body=body,
            gateway_url=gateway_url,
        )
        return MailboxMessageResponse.model_validate(resp.json())

    def quarantined_extract(
        self,
        *,
        untrusted_text: str,
        extraction_goal: str,
        output_schema: dict[str, Any],
        model: str | None = None,
        routing_policy: dict[str, Any] | None = None,
        policy: QuarantinedExtractPolicy | dict[str, Any] | None = None,
        gateway_url: str | None = None,
    ) -> QuarantinedExtractResponse:
        """Runs CaMeL-style Q-LLM extraction without tainting the privileged parent task."""
        payload: dict[str, Any] = {
            "task_id": str(self.task_id),
            "attempt_epoch": self.attempt_epoch,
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
        resp = self._gateway_request(
            "POST",
            "/v1/quarantine/extract",
            json_body=payload,
            gateway_url=gateway_url,
        )
        return QuarantinedExtractResponse.model_validate(resp.json())

    def responses_create(
        self,
        step_key: str,
        model: str,
        input_data: Any,
        *,
        instructions: str | None = None,
        max_output_tokens: int | None = None,
        temperature: float | None = None,
        tools: list[dict[str, Any]] | None = None,
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Executes an OpenAI Responses API call via `POST /v1/responses`."""
        payload: dict[str, Any] = {
            "model": model,
            "input": input_data,
            "step_key": step_key,
        }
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
        resp = self._gateway_request(
            "POST",
            "/v1/responses",
            json_body=payload,
            extra_headers={"X-Orbit-Step-Key": step_key},
            gateway_url=gateway_url,
        )
        return dict(resp.json())

    def embeddings(
        self,
        step_key: str,
        model: str,
        input_data: str | list[str],
        *,
        dimensions: int | None = None,
        encoding_format: str | None = None,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Generates governed embeddings via `POST /v1/embeddings`."""
        payload: dict[str, Any] = {
            "model": model,
            "input": input_data,
            "step_key": step_key,
        }
        if dimensions is not None:
            payload["dimensions"] = dimensions
        if encoding_format is not None:
            payload["encoding_format"] = encoding_format
        resp = self._gateway_request(
            "POST",
            "/v1/embeddings",
            json_body=payload,
            extra_headers={"X-Orbit-Step-Key": step_key},
            gateway_url=gateway_url,
        )
        return dict(resp.json())

    def subscribe_topic(
        self,
        topic: str,
        mailbox_id: str | None = None,
        *,
        gateway_url: str | None = None,
    ) -> TopicSubscriptionDto:
        """Subscribes a mailbox (defaults to `task-<task_id>`) to a workflow pub-sub topic."""
        mbox = mailbox_id or f"task-{self.task_id}"
        resp = self._gateway_request(
            "POST",
            "/v1/topics/subscribe",
            json_body={"topic": topic, "mailbox_id": mbox},
            gateway_url=gateway_url,
        )
        return TopicSubscriptionDto.model_validate(resp.json())

    def publish_topic(
        self,
        topic: str,
        message_type: str,
        payload: Any,
        *,
        schema: dict[str, Any] | None = None,
        schema_version: int = 1,
        ttl_seconds: int = 60,
        max_deliveries: int = 3,
        auto_steer_siblings: bool = True,
        gateway_url: str | None = None,
    ) -> PublishTopicResponse:
        """Publishes a typed message to all mailboxes subscribed to `topic` in this workflow."""
        body: dict[str, Any] = {
            "topic": topic,
            "message_type": message_type,
            "schema_version": schema_version,
            "payload": payload,
            "ttl_seconds": ttl_seconds,
            "max_deliveries": max_deliveries,
            "auto_steer_siblings": auto_steer_siblings,
        }
        if schema is not None:
            body["payload_schema"] = schema
        resp = self._gateway_request(
            "POST",
            "/v1/topics/publish",
            json_body=body,
            gateway_url=gateway_url,
        )
        return PublishTopicResponse.model_validate(resp.json())

    def receive_messages(
        self,
        mailbox_id: str | None = None,
        *,
        limit: int = 10,
        gateway_url: str | None = None,
    ) -> list[MailboxMessageResponse]:
        """Claims pending messages from a mailbox (propagating taint onto this task)."""
        mbox = mailbox_id or f"task-{self.task_id}"
        resp = self._gateway_request(
            "POST",
            f"/v1/mailboxes/{mbox}/receive",
            json_body={"limit": limit},
            gateway_url=gateway_url,
        )
        return ReceiveMailboxResponse.model_validate(resp.json()).messages

    def ack_message(
        self,
        message_id: UUID | str,
        *,
        gateway_url: str | None = None,
    ) -> MailboxMessageResponse:
        """Acknowledges delivered message processing."""
        resp = self._gateway_request(
            "POST",
            f"/v1/messages/{message_id}/ack",
            gateway_url=gateway_url,
        )
        return MailboxMessageResponse.model_validate(resp.json())

    def nack_message(
        self,
        message_id: UUID | str,
        *,
        reason: str = "nacked",
        gateway_url: str | None = None,
    ) -> MailboxMessageResponse:
        """Negatively acknowledges a message (routes to DLQ when `max_deliveries` exhausted)."""
        resp = self._gateway_request(
            "POST",
            f"/v1/messages/{message_id}/nack",
            json_body={"reason": reason},
            gateway_url=gateway_url,
        )
        return MailboxMessageResponse.model_validate(resp.json())

    def build_context(
        self,
        *,
        upstream_task_ids: list[UUID | str] | None = None,
        blackboard_keys: list[dict[str, Any]] | None = None,
        artifact_refs: list[dict[str, Any]] | None = None,
        target_model_id: str | None = None,
        budget_config: dict[str, Any] | None = None,
        workflow_id: UUID | str | None = None,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Assembles a bounded, taint-tracked cross-model context bundle for this task."""
        wf_id = str(workflow_id) if workflow_id is not None else None
        if wf_id is None:
            t_resp = self._gateway_request(
                "GET",
                f"/v1/tasks/{self.task_id}",
                gateway_url=gateway_url,
            )
            wf_id = str(t_resp.json()["workflow_id"])
        payload: dict[str, Any] = {
            "workflow_id": wf_id,
            "target_task_id": str(self.task_id),
            "upstream_task_ids": [str(u) for u in (upstream_task_ids or [])],
            "blackboard_keys": blackboard_keys or [],
            "artifact_refs": artifact_refs or [],
        }
        if target_model_id is not None:
            payload["target_model_id"] = target_model_id
        if budget_config is not None:
            payload["budget_config"] = budget_config
        resp = self._gateway_request(
            "POST",
            "/v1/context/build",
            json_body=payload,
            gateway_url=gateway_url,
        )
        return dict(resp.json()["bundle"])

    def workspace_read(
        self,
        workspace_id: UUID | str,
        rel_path: str,
        *,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Reads a tracked workspace file through the kernel boundary with task epoch fencing."""
        resp = self._gateway_request(
            "POST",
            f"/v1/workspaces/{workspace_id}/read",
            json_body={
                "rel_path": rel_path,
                "attempt_epoch": self.attempt_epoch,
            },
            gateway_url=gateway_url,
        )
        return dict(resp.json())

    def workspace_commit(
        self,
        workspace_id: UUID | str,
        ops: list[dict[str, Any]],
        *,
        sandbox_enforcement_tier: str = "unenforced_dev",
        base_tree_sha: str | None = None,
        post_tree_sha: str | None = None,
        diff_text: str | None = None,
        reservation_ttl_secs: int | None = 15,
        gateway_url: str | None = None,
    ) -> dict[str, Any]:
        """Commits workspace patch operations through STORM OCC with this task's fencing epoch."""
        payload: dict[str, Any] = {
            "attempt_epoch": self.attempt_epoch,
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
        resp = self._gateway_request(
            "POST",
            f"/v1/workspaces/{workspace_id}/commit",
            json_body=payload,
            gateway_url=gateway_url,
        )
        return dict(resp.json())
