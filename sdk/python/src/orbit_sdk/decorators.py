"""DBOS/Inngest-style zero-rewrite Python decorators backed by ORBIT's durable kernel.

Example:
    ```python
    from orbit_sdk import OrbitApp

    app = OrbitApp(base_url="http://127.0.0.1:8080")

    @app.step(name="fetch_doc")
    async def fetch_doc(doc_id: str) -> dict:
        return {"doc_id": doc_id, "text": "..."}

    @app.agent(name="research_agent", daily_budget_usd=1.0)
    async def research_agent(topic: str) -> dict:
        doc = await fetch_doc(topic)
        return {"summary": doc}
    ```
"""

from __future__ import annotations

import asyncio
import contextlib
import contextvars
import functools
import inspect
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, ParamSpec, TypeVar, overload
from uuid import UUID, uuid4

import httpx

from orbit_sdk.client import OrbitClient
from orbit_sdk.models import BudgetLimits

P = ParamSpec("P")
R = TypeVar("R")

_ACTIVE_RUN: contextvars.ContextVar[_ActiveAgentRun | None] = contextvars.ContextVar(
    "orbit_app_active_run", default=None
)


@dataclass
class _ActiveAgentRun:
    app: OrbitApp
    workflow_id: UUID
    task_id: UUID
    attempt_epoch: int
    checkpoints: dict[str, Any]
    step_counts: dict[str, int]
    task_token: str | None = None

    def next_step_key(self, name: str) -> str:
        idx = self.step_counts.get(name, 0) + 1
        self.step_counts[name] = idx
        return f"{name}:{idx}"


def _usd_to_nano_usd(usd: float | None) -> int | None:
    if usd is None:
        return None
    return max(0, int(round(usd * 1_000_000_000)))


def _deterministic_agent_uuid(name: str) -> UUID:
    import hashlib

    digest = hashlib.sha256(f"orbit-app-agent:{name}".encode()).digest()
    return UUID(bytes=digest[:16], version=4)


class OrbitApp:
    """Ergonomic decorator runtime routing `@app.agent`, `@app.step`, and `app.llm`
    durably through an ORBIT daemon (`orbitd`).
    """

    def __init__(
        self,
        *,
        base_url: str = "http://127.0.0.1:8080",
        api_key: str | None = None,
        client: OrbitClient | None = None,
        timeout: float = 30.0,
    ) -> None:
        self._owns_client = client is None
        self.client = client or OrbitClient(base_url=base_url, api_key=api_key, timeout=timeout)
        self.base_url = str(
            getattr(self.client, "base_url", None)
            or getattr(self.client, "_base_url", None)
            or base_url
        ).rstrip("/")
        self._registered_agents: dict[str, UUID] = {}
        self._api_key = api_key

    def close(self) -> None:
        if self._owns_client:
            self.client.close()

    def _ensure_agent_registered(
        self,
        *,
        name: str,
        agent_id: UUID | None = None,
        version: str = "1.0.0",
        runtime: str = "python",
        entrypoint: str | None = None,
        daily_budget_usd: float | None = None,
    ) -> UUID:
        if name in self._registered_agents:
            return self._registered_agents[name]
        aid = agent_id or _deterministic_agent_uuid(name)
        budget_nano = _usd_to_nano_usd(daily_budget_usd)
        default_budget = (
            BudgetLimits(cost_nano_usd=budget_nano)
            if budget_nano is not None
            else BudgetLimits()
        )
        from datetime import UTC, datetime, timedelta

        from orbit_sdk.models import CapabilityGrantDto

        exp = datetime.now(UTC) + timedelta(days=365)
        caps = [
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "state_read", "namespace": "workflow.*"},
                expires_at=exp,
            ),
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "state_write", "namespace": "workflow.*"},
                expires_at=exp,
            ),
        ]
        with contextlib.suppress(Exception):
            # Idempotent: agent may already exist across process restarts
            self.client.register_agent(
                agent_id=aid,
                version=version,
                name=name,
                runtime=runtime,
                entrypoint=entrypoint or f"orbit_app:{name}",
                capability_ceiling=caps,
                default_budget=default_budget,
            )
        self._registered_agents[name] = aid
        return aid

    def _load_step_checkpoints(self, task_id: UUID) -> dict[str, Any]:
        cached: dict[str, Any] = {}
        try:
            exec_resp = self.client.get_execution(task_id)
            for cp in exec_resp.checkpoints:
                if cp.step_key and cp.output_json is not None:
                    cached[cp.step_key] = cp.output_json
        except Exception:
            pass
        return cached

    def _persist_step_checkpoint(
        self,
        run: _ActiveAgentRun,
        step_key: str,
        value: Any,
    ) -> None:
        safe_step = step_key.replace(":", "_")
        bb_key = f"step_{run.task_id}_{safe_step}"
        existing_version = 0
        try:
            existing = self.client.get_state("workflow", str(run.workflow_id), bb_key)
            if existing is not None:
                existing_version = int(getattr(existing, "version", 0))
        except Exception:
            existing_version = 0

        headers: dict[str, str] = {
            "X-Orbit-Task-Id": str(run.task_id),
            "X-Orbit-Attempt-Epoch": str(run.attempt_epoch),
        }
        if run.task_token:
            headers["X-Orbit-Task-Token"] = run.task_token
        resp = self.client._client.put(
            f"/v1/state/workflow/{run.workflow_id}/{bb_key}",
            headers=headers,
            json={
                "value": value,
                "expected_version": existing_version,
                "conflict_policy": "reject_stale",
            },
        )
        resp.raise_for_status()
        run.checkpoints[step_key] = value

    def _lookup_step_checkpoint(self, run: _ActiveAgentRun, step_key: str) -> tuple[bool, Any]:
        if step_key in run.checkpoints:
            return True, run.checkpoints[step_key]
        try:
            bb_key = f"step_{run.task_id}_{step_key.replace(':', '_')}"
            resp = self.client._client.get(
                f"/v1/state/workflow/{run.workflow_id}/{bb_key}",
                headers={
                    "X-Orbit-Task-Id": str(run.task_id),
                    "X-Orbit-Attempt-Epoch": str(run.attempt_epoch),
                },
            )
            if resp.status_code == 200:
                data = resp.json()
                entry = data.get("entry") or data
                val = entry.get("value")
                run.checkpoints[step_key] = val
                return True, val
        except Exception:
            pass
        return False, None

    @overload
    def step(self, fn: Callable[P, R]) -> Callable[P, R]: ...

    @overload
    def step(
        self,
        fn: None = None,
        *,
        name: str | None = None,
    ) -> Callable[[Callable[P, R]], Callable[P, R]]: ...

    def step(
        self,
        fn: Callable[P, R] | None = None,
        *,
        name: str | None = None,
    ) -> Any:
        """Decorator providing durable memoization for sync or async steps inside `@app.agent`."""

        def decorator(func: Callable[P, R]) -> Callable[P, R]:
            step_name = name or func.__name__
            if inspect.iscoroutinefunction(func):

                @functools.wraps(func)
                async def async_wrapper(*args: P.args, **kwargs: P.kwargs) -> Any:
                    run = _ACTIVE_RUN.get()
                    if run is None:
                        return await func(*args, **kwargs)
                    step_key = run.next_step_key(step_name)
                    hit, cached = self._lookup_step_checkpoint(run, step_key)
                    if hit:
                        return cached
                    result = await func(*args, **kwargs)
                    self._persist_step_checkpoint(run, step_key, result)
                    return result

                return async_wrapper  # type: ignore[return-value]

            @functools.wraps(func)
            def sync_wrapper(*args: P.args, **kwargs: P.kwargs) -> Any:
                run = _ACTIVE_RUN.get()
                if run is None:
                    return func(*args, **kwargs)
                step_key = run.next_step_key(step_name)
                hit, cached = self._lookup_step_checkpoint(run, step_key)
                if hit:
                    return cached
                result = func(*args, **kwargs)
                self._persist_step_checkpoint(run, step_key, result)
                return result

            return sync_wrapper  # type: ignore[return-value]

        if fn is not None:
            return decorator(fn)
        return decorator

    @overload
    def agent(self, fn: Callable[P, R]) -> Callable[P, R]: ...

    @overload
    def agent(
        self,
        fn: None = None,
        *,
        name: str | None = None,
        agent_id: UUID | None = None,
        version: str = "1.0.0",
        runtime: str = "python",
        daily_budget_usd: float | None = None,
    ) -> Callable[[Callable[P, R]], Callable[P, R]]: ...

    def agent(
        self,
        fn: Callable[P, R] | None = None,
        *,
        name: str | None = None,
        agent_id: UUID | None = None,
        version: str = "1.0.0",
        runtime: str = "python",
        daily_budget_usd: float | None = None,
    ) -> Any:
        """Decorator binding a sync or async function to a durable ORBIT workflow & task.

        Callers may pass optional `workflow_id`, `idempotency_key`, or `task_id` keyword
        arguments to resume a previously started durable run with `$0` step replay.
        """

        def decorator(func: Callable[P, R]) -> Callable[P, R]:
            agent_name = name or func.__name__

            def _start_run(
                args: tuple[Any, ...],
                kwargs: dict[str, Any],
            ) -> tuple[_ActiveAgentRun, dict[str, Any]]:
                wf_id: UUID = kwargs.pop("workflow_id", None) or uuid4()
                idem_key: str = kwargs.pop("idempotency_key", None) or f"app:{agent_name}:{wf_id}"
                explicit_task_id: UUID | None = kwargs.pop("task_id", None)

                aid = self._ensure_agent_registered(
                    name=agent_name,
                    agent_id=agent_id,
                    version=version,
                    runtime=runtime,
                    daily_budget_usd=daily_budget_usd,
                )
                budget_nano = _usd_to_nano_usd(daily_budget_usd)
                budget_limits = (
                    BudgetLimits(cost_nano_usd=budget_nano)
                    if budget_nano is not None
                    else BudgetLimits()
                )
                json_types = (str, int, float, bool, list, dict, type(None))
                input_data: dict[str, Any] = {
                    "args": [repr(a) for a in args],
                    "kwargs": {k: v for k, v in kwargs.items() if isinstance(v, json_types)},
                }
                from datetime import UTC, datetime, timedelta

                from orbit_sdk.models import CapabilityGrantDto

                exp = datetime.now(UTC) + timedelta(hours=24)
                req_caps = [
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "state_read", "namespace": "workflow.*"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "state_write", "namespace": "workflow.*"},
                        expires_at=exp,
                    ),
                ]
                if explicit_task_id is not None:
                    task_dto = self.client.get_task(explicit_task_id)
                else:
                    task_dto = self.client.submit_task(
                        workflow_id=wf_id,
                        agent_id=aid,
                        agent_version=version,
                        idempotency_key=idem_key,
                        input_data=input_data,
                        requested_capabilities=req_caps,
                        budget_override=budget_limits,
                    )
                task_id = explicit_task_id or task_dto.task_id
                attempt_epoch = int(task_dto.attempt_epoch)
                checkpoints = self._load_step_checkpoints(task_id)
                run = _ActiveAgentRun(
                    app=self,
                    workflow_id=wf_id,
                    task_id=task_id,
                    attempt_epoch=attempt_epoch,
                    checkpoints=checkpoints,
                    step_counts={},
                )
                return run, kwargs

            if inspect.iscoroutinefunction(func):

                @functools.wraps(func)
                async def async_wrapper(*args: Any, **kwargs: Any) -> Any:
                    run, clean_kwargs = _start_run(args, dict(kwargs))
                    token = _ACTIVE_RUN.set(run)
                    try:
                        return await func(*args, **clean_kwargs)
                    finally:
                        _ACTIVE_RUN.reset(token)

                return async_wrapper  # type: ignore[return-value]

            @functools.wraps(func)
            def sync_wrapper(*args: Any, **kwargs: Any) -> Any:
                run, clean_kwargs = _start_run(args, dict(kwargs))
                token = _ACTIVE_RUN.set(run)
                try:
                    return func(*args, **clean_kwargs)
                finally:
                    _ACTIVE_RUN.reset(token)

            return sync_wrapper  # type: ignore[return-value]

        if fn is not None:
            return decorator(fn)
        return decorator

    def llm(
        self,
        *,
        model: str = "auto",
        messages: list[dict[str, Any]],
        step_key: str | None = None,
        temperature: float | None = None,
        max_tokens: int | None = None,
        routing_policy: dict[str, Any] | None = None,
        extra_headers: dict[str, str] | None = None,
    ) -> dict[str, Any]:
        """Routes a chat completion strictly through `orbit-gateway` with active task identity."""
        run = _ACTIVE_RUN.get()
        headers: dict[str, str] = {}
        if self._api_key:
            headers["Authorization"] = f"Bearer {self._api_key}"
        if run is not None:
            headers["X-Orbit-Task-Id"] = str(run.task_id)
            headers["X-Orbit-Attempt-Epoch"] = str(run.attempt_epoch)
            effective_step = step_key or run.next_step_key("llm")
            headers["X-Orbit-Step-Key"] = effective_step
        elif step_key:
            headers["X-Orbit-Step-Key"] = step_key
        if extra_headers:
            headers.update(extra_headers)

        body: dict[str, Any] = {
            "model": model,
            "messages": messages,
        }
        if temperature is not None:
            body["temperature"] = temperature
        if max_tokens is not None:
            body["max_tokens"] = max_tokens
        if routing_policy is not None:
            body["routing_policy"] = routing_policy

        resp = httpx.post(
            f"{self.base_url}/v1/chat/completions",
            headers=headers,
            json=body,
            timeout=120.0,
        )
        resp.raise_for_status()
        return resp.json()

    async def allm(
        self,
        *,
        model: str = "auto",
        messages: list[dict[str, Any]],
        step_key: str | None = None,
        temperature: float | None = None,
        max_tokens: int | None = None,
        routing_policy: dict[str, Any] | None = None,
        extra_headers: dict[str, str] | None = None,
    ) -> dict[str, Any]:
        """Async variant of [`llm`] routing through `orbit-gateway`."""
        return await asyncio.to_thread(
            self.llm,
            model=model,
            messages=messages,
            step_key=step_key,
            temperature=temperature,
            max_tokens=max_tokens,
            routing_policy=routing_policy,
            extra_headers=extra_headers,
        )
