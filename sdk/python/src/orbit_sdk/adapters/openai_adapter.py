"""5-minute drop-in OpenAI gateway wedge (`POST /v1/chat/completions`)."""

from __future__ import annotations

import json
import os
from collections.abc import AsyncIterator, Iterator
from dataclasses import dataclass
from typing import Any

import httpx

from orbit_sdk.context import TaskContext
from orbit_sdk.errors import OrbitError, error_from_api
from orbit_sdk.models import ApiErrorResponse


def _gateway_base_url(ctx: TaskContext, gateway_url: str | None = None) -> str:
    raw = (
        gateway_url
        or getattr(ctx, "gateway_url", None)
        or os.environ.get("ORBIT_GATEWAY_URL", "")
    )
    base = str(raw).strip().rstrip("/")
    if not base:
        raise OrbitError(
            code="GATEWAY_UNCONFIGURED",
            message="ORBIT_GATEWAY_URL is not set",
            retryable=False,
        )
    return base


def orbit_openai_client_kwargs(
    ctx: TaskContext,
    *,
    step_key_prefix: str = "openai",
    routing_policy: dict[str, Any] | None = None,
    cache_policy: dict[str, Any] | None = None,
    gateway_url: str | None = None,
) -> dict[str, Any]:
    """Returns drop-in kwargs for `openai.OpenAI(**kwargs)` / `openai.AsyncOpenAI(**kwargs)`."""
    base = _gateway_base_url(ctx, gateway_url)
    headers: dict[str, str] = {
        "X-Orbit-Task-Id": str(ctx.task_id),
        "X-Orbit-Attempt-Epoch": str(ctx.attempt_epoch),
        "X-Orbit-Step-Key-Prefix": step_key_prefix,
    }
    if ctx.traceparent:
        headers["traceparent"] = ctx.traceparent
    if routing_policy is not None:
        headers["X-Orbit-Routing-Policy"] = json.dumps(routing_policy)
    if cache_policy is not None:
        headers["X-Orbit-Cache-Policy"] = json.dumps(cache_policy)

    token = getattr(ctx, "_task_token", None) or os.environ.get(
        "ORBIT_TASK_TOKEN", "orbit-managed"
    )
    return {
        "base_url": f"{base}/v1",
        "api_key": token,
        "default_headers": headers,
    }


@dataclass
class OrbitChatMessage:
    role: str
    content: str | None
    tool_calls: list[dict[str, Any]] | None = None


@dataclass
class OrbitChatChoice:
    index: int
    message: OrbitChatMessage
    finish_reason: str | None = None


@dataclass
class OrbitCompletionUsage:
    prompt_tokens: int
    completion_tokens: int
    total_tokens: int


@dataclass
class OrbitChatCompletion:
    id: str
    model: str
    choices: list[OrbitChatChoice]
    usage: OrbitCompletionUsage
    orbit_replayed: bool
    orbit_cache_hit: bool
    orbit_cost_nano_usd: int
    raw: dict[str, Any]


@dataclass
class OrbitDeltaMessage:
    role: str | None = None
    content: str | None = None
    reasoning_content: str | None = None
    tool_calls: list[dict[str, Any]] | None = None


@dataclass
class OrbitStreamChoice:
    index: int
    delta: OrbitDeltaMessage
    finish_reason: str | None = None


@dataclass
class OrbitChatCompletionChunk:
    id: str
    model: str
    choices: list[OrbitStreamChoice]
    usage: OrbitCompletionUsage | None
    orbit_replayed: bool
    orbit_cache_hit: bool
    raw: dict[str, Any]


def _parse_chunk(
    data: dict[str, Any], headers: httpx.Headers | None = None
) -> OrbitChatCompletionChunk:
    raw_choices = data.get("choices") or []
    choices: list[OrbitStreamChoice] = []
    for idx, ch in enumerate(raw_choices):
        d = ch.get("delta") or {}
        choices.append(
            OrbitStreamChoice(
                index=int(ch.get("index", idx)),
                delta=OrbitDeltaMessage(
                    role=d.get("role"),
                    content=d.get("content"),
                    reasoning_content=d.get("reasoning_content"),
                    tool_calls=d.get("tool_calls"),
                ),
                finish_reason=ch.get("finish_reason"),
            )
        )
    usage_obj: OrbitCompletionUsage | None = None
    if isinstance(data.get("usage"), dict):
        u = data["usage"]
        p = int(u.get("prompt_tokens", 0))
        c = int(u.get("completion_tokens", 0))
        t = int(u.get("total_tokens", p + c))
        usage_obj = OrbitCompletionUsage(prompt_tokens=p, completion_tokens=c, total_tokens=t)
    replayed = bool(headers is not None and headers.get("x-orbit-replayed", "").lower() == "true")
    cache_hit = bool(headers is not None and headers.get("x-orbit-cache-hit", "").lower() == "true")
    return OrbitChatCompletionChunk(
        id=str(data.get("id", "")),
        model=str(data.get("model", "")),
        choices=choices,
        usage=usage_obj,
        orbit_replayed=replayed,
        orbit_cache_hit=cache_hit,
        raw=data,
    )


def _parse_completion(
    data: dict[str, Any], headers: httpx.Headers | None = None
) -> OrbitChatCompletion:
    raw_choices = data.get("choices") or []
    choices: list[OrbitChatChoice] = []
    for idx, ch in enumerate(raw_choices):
        msg = ch.get("message") or {}
        choices.append(
            OrbitChatChoice(
                index=int(ch.get("index", idx)),
                message=OrbitChatMessage(
                    role=str(msg.get("role", "assistant")),
                    content=msg.get("content"),
                    tool_calls=msg.get("tool_calls"),
                ),
                finish_reason=ch.get("finish_reason"),
            )
        )
    usage_raw = data.get("usage") or {}
    prompt_tok = int(usage_raw.get("prompt_tokens", 0))
    comp_tok = int(usage_raw.get("completion_tokens", 0))
    total_tok = int(usage_raw.get("total_tokens", prompt_tok + comp_tok))
    replayed = bool(
        data.get("orbit_replayed", False)
        or (headers is not None and headers.get("x-orbit-replayed", "").lower() == "true")
    )
    cache_hit = bool(
        data.get("orbit_cache_hit", False)
        or (headers is not None and headers.get("x-orbit-cache-hit", "").lower() == "true")
    )
    cost_nano = int(data.get("orbit_cost_nano_usd", 0))
    return OrbitChatCompletion(
        id=str(data.get("id", "")),
        model=str(data.get("model", "")),
        choices=choices,
        usage=OrbitCompletionUsage(
            prompt_tokens=prompt_tok,
            completion_tokens=comp_tok,
            total_tokens=total_tok,
        ),
        orbit_replayed=replayed,
        orbit_cache_hit=cache_hit,
        orbit_cost_nano_usd=cost_nano,
        raw=data,
    )


def _raise_gateway_error(resp: httpx.Response) -> None:
    if resp.is_success:
        return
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


class _SyncCompletions:
    def __init__(self, parent: OrbitOpenAIClient) -> None:
        self._parent = parent

    def create(
        self,
        *,
        model: str,
        messages: list[dict[str, Any]],
        temperature: float | None = None,
        max_tokens: int = 256,
        stream: bool = False,
        step_key: str | None = None,
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        **extra: Any,
    ) -> OrbitChatCompletion | Iterator[OrbitChatCompletionChunk]:
        resolved_key = step_key or self._parent._next_step_key()
        headers = {
            "Authorization": f"Bearer {self._parent._token}",
            "X-Orbit-Task-Id": str(self._parent._ctx.task_id),
            "X-Orbit-Attempt-Epoch": str(self._parent._ctx.attempt_epoch),
            "X-Orbit-Step-Key": resolved_key,
        }
        if self._parent._ctx.traceparent:
            headers["traceparent"] = self._parent._ctx.traceparent

        body: dict[str, Any] = {
            "model": model,
            "messages": messages,
            "max_tokens": max_tokens,
            **extra,
        }
        if stream:
            body["stream"] = True
        if temperature is not None:
            body["temperature"] = temperature
        rp = routing_policy if routing_policy is not None else self._parent._routing_policy
        if rp is not None:
            body["routing_policy"] = rp
        cp = cache_policy if cache_policy is not None else self._parent._cache_policy
        if cp is not None:
            body["cache_policy"] = cp

        if stream:
            return self._stream_sync(headers, body)

        resp = self._parent._http.post(
            f"{self._parent._base}/v1/chat/completions",
            headers=headers,
            json=body,
            timeout=self._parent._timeout,
        )
        _raise_gateway_error(resp)
        return _parse_completion(resp.json(), resp.headers)

    def _stream_sync(
        self, headers: dict[str, str], body: dict[str, Any]
    ) -> Iterator[OrbitChatCompletionChunk]:
        with self._parent._http.stream(
            "POST",
            f"{self._parent._base}/v1/chat/completions",
            headers=headers,
            json=body,
            timeout=self._parent._timeout,
        ) as resp:
            if not resp.is_success:
                resp.read()
                _raise_gateway_error(resp)
            resp_headers = resp.headers
            for line in resp.iter_lines():
                if not line or line.startswith(":"):
                    continue
                if line.startswith("data:"):
                    payload = line[5:].strip()
                    if payload == "[DONE]":
                        break
                    yield _parse_chunk(json.loads(payload), resp_headers)


class _SyncChat:
    def __init__(self, parent: OrbitOpenAIClient) -> None:
        self.completions = _SyncCompletions(parent)


class OrbitOpenAIClient:
    """Zero-dependency OpenAI-compatible client routed through ORBIT's `/v1/chat/completions`."""

    def __init__(
        self,
        ctx: TaskContext,
        *,
        step_key_prefix: str = "openai",
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        gateway_url: str | None = None,
        timeout: float = 240.0,
    ) -> None:
        self._ctx = ctx
        self._base = _gateway_base_url(ctx, gateway_url)
        self._async_http: httpx.AsyncClient | None = None
        self._token = getattr(ctx, "_task_token", None) or os.environ.get(
            "ORBIT_TASK_TOKEN", "orbit-managed"
        )
        self._prefix = step_key_prefix
        self._seq = 0
        self._routing_policy = routing_policy
        self._cache_policy = cache_policy
        self._timeout = timeout
        self._http = ctx._http if ctx._http is not None else httpx.Client(timeout=timeout)
        self._owns_http = ctx._http is None
        self.chat = _SyncChat(self)

    def _next_step_key(self) -> str:
        self._seq += 1
        return f"{self._prefix}:chat:{self._seq}"

    def close(self) -> None:
        if self._owns_http:
            self._http.close()


class _AsyncCompletions:
    def __init__(self, parent: AsyncOrbitOpenAIClient) -> None:
        self._parent = parent

    async def create(
        self,
        *,
        model: str,
        messages: list[dict[str, Any]],
        temperature: float | None = None,
        max_tokens: int = 256,
        stream: bool = False,
        step_key: str | None = None,
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        **extra: Any,
    ) -> OrbitChatCompletion | AsyncIterator[OrbitChatCompletionChunk]:
        resolved_key = step_key or self._parent._next_step_key()
        headers = {
            "Authorization": f"Bearer {self._parent._token}",
            "X-Orbit-Task-Id": str(self._parent._ctx.task_id),
            "X-Orbit-Attempt-Epoch": str(self._parent._ctx.attempt_epoch),
            "X-Orbit-Step-Key": resolved_key,
        }
        if self._parent._ctx.traceparent:
            headers["traceparent"] = self._parent._ctx.traceparent

        body: dict[str, Any] = {
            "model": model,
            "messages": messages,
            "max_tokens": max_tokens,
            **extra,
        }
        if stream:
            body["stream"] = True
        if temperature is not None:
            body["temperature"] = temperature
        rp = routing_policy if routing_policy is not None else self._parent._routing_policy
        if rp is not None:
            body["routing_policy"] = rp
        cp = cache_policy if cache_policy is not None else self._parent._cache_policy
        if cp is not None:
            body["cache_policy"] = cp

        if stream:
            return self._stream_async(headers, body)

        client = getattr(self._parent, "_async_http", None)
        if client is None:
            client = httpx.AsyncClient(timeout=self._parent._timeout)
            self._parent._async_http = client
        resp = await client.post(
            f"{self._parent._base}/v1/chat/completions",
            headers=headers,
            json=body,
        )
        _raise_gateway_error(resp)
        return _parse_completion(resp.json(), resp.headers)

    async def _stream_async(
        self, headers: dict[str, str], body: dict[str, Any]
    ) -> AsyncIterator[OrbitChatCompletionChunk]:
        client = getattr(self._parent, "_async_http", None)
        if client is None:
            client = httpx.AsyncClient(timeout=self._parent._timeout)
            self._parent._async_http = client
        async with client.stream(
            "POST",
            f"{self._parent._base}/v1/chat/completions",
            headers=headers,
            json=body,
        ) as resp:
            if not resp.is_success:
                await resp.aread()
                _raise_gateway_error(resp)
            resp_headers = resp.headers
            async for line in resp.aiter_lines():
                if not line or line.startswith(":"):
                    continue
                if line.startswith("data:"):
                    payload = line[5:].strip()
                    if payload == "[DONE]":
                        break
                    yield _parse_chunk(json.loads(payload), resp_headers)


class _AsyncChat:
    def __init__(self, parent: AsyncOrbitOpenAIClient) -> None:
        self.completions = _AsyncCompletions(parent)


class AsyncOrbitOpenAIClient:
    """Async OpenAI-compatible client routed through ORBIT's `/v1/chat/completions`."""

    def __init__(
        self,
        ctx: TaskContext,
        *,
        step_key_prefix: str = "openai",
        routing_policy: dict[str, Any] | None = None,
        cache_policy: dict[str, Any] | None = None,
        gateway_url: str | None = None,
        timeout: float = 240.0,
    ) -> None:
        self._ctx = ctx
        self._base = _gateway_base_url(ctx, gateway_url)
        self._async_http: httpx.AsyncClient | None = None
        self._token = getattr(ctx, "_task_token", None) or os.environ.get(
            "ORBIT_TASK_TOKEN", "orbit-managed"
        )
        self._prefix = step_key_prefix
        self._seq = 0
        self._routing_policy = routing_policy
        self._cache_policy = cache_policy
        self._timeout = timeout
        self.chat = _AsyncChat(self)

    def _next_step_key(self) -> str:
        self._seq += 1
        return f"{self._prefix}:chat:{self._seq}"


class OrbitOpenAIAgentsRunner:
    """Thin 3-line runner routing OpenAI chat/responses calls through `orbit-gateway`
    with durable task identity, budget caps, PII masking, and step checkpoint memoization.
    """

    def __init__(
        self,
        orbit_client: Any,
        *,
        workflow_id: Any,
        task_id: Any,
        attempt_epoch: int = 1,
        step_key_prefix: str = "openai-agents",
        routing_policy: dict[str, Any] | None = None,
        extra_headers: dict[str, str] | None = None,
        timeout: float = 120.0,
    ) -> None:
        self._orbit_client = orbit_client
        raw_base = (
            getattr(orbit_client, "base_url", None)
            or getattr(orbit_client, "_base_url", None)
            or str(orbit_client._client.base_url)
        )
        self._base = str(raw_base).rstrip("/")
        self._workflow_id = workflow_id
        self._task_id = task_id
        self._attempt_epoch = attempt_epoch
        self._prefix = step_key_prefix
        self._routing_policy = routing_policy
        self._extra_headers = dict(extra_headers or {})
        self._timeout = timeout
        self._seq = 0
        self._memo: dict[str, dict[str, Any]] = {}

    def _next_step_key(self) -> str:
        self._seq += 1
        return f"{self._prefix}:call:{self._seq}"

    def _headers(self, step_key: str) -> dict[str, str]:
        headers: dict[str, str] = {
            "X-Orbit-Task-Id": str(self._task_id),
            "X-Orbit-Attempt-Epoch": str(self._attempt_epoch),
            "X-Orbit-Step-Key": step_key,
        }
        api_key = getattr(self._orbit_client, "_api_key", None) or os.environ.get("ORBIT_API_KEY")
        if api_key:
            headers["Authorization"] = f"Bearer {api_key}"
        headers.update(self._extra_headers)
        return headers

    def run_chat(
        self,
        *,
        model: str = "auto",
        messages: list[dict[str, Any]],
        step_key: str | None = None,
        temperature: float | None = None,
        max_tokens: int | None = None,
        **extra: Any,
    ) -> dict[str, Any]:
        effective_step = step_key or self._next_step_key()
        if effective_step in self._memo:
            return self._memo[effective_step]

        body: dict[str, Any] = {
            "model": model,
            "messages": messages,
            **extra,
        }
        if temperature is not None:
            body["temperature"] = temperature
        if max_tokens is not None:
            body["max_tokens"] = max_tokens
        if self._routing_policy is not None:
            body["routing_policy"] = self._routing_policy

        resp = httpx.post(
            f"{self._base}/v1/chat/completions",
            headers=self._headers(effective_step),
            json=body,
            timeout=self._timeout,
        )
        _raise_gateway_error(resp)
        data = resp.json()
        self._memo[effective_step] = data
        return data

    def reset_sequence(self) -> None:
        self._seq = 0


class _WrappedOpenAICompletions:
    def __init__(self, runner: OrbitOpenAIAgentsRunner) -> None:
        self._runner = runner

    def create(self, **kwargs: Any) -> dict[str, Any]:
        return self._runner.run_chat(**kwargs)


class _WrappedOpenAIChat:
    def __init__(self, runner: OrbitOpenAIAgentsRunner) -> None:
        self.completions = _WrappedOpenAICompletions(runner)


class _WrappedOpenAIClient:
    """Drop-in wrapper forwarding `.chat.completions.create(...)` through `orbit-gateway`."""

    def __init__(self, raw_client: Any, runner: OrbitOpenAIAgentsRunner) -> None:
        self._raw = raw_client
        self.orbit_runner = runner
        self.chat = _WrappedOpenAIChat(runner)

    def __getattr__(self, name: str) -> Any:
        return getattr(self._raw, name)


def wrap_openai_client(
    client: Any,
    orbit_client: Any,
    *,
    workflow_id: Any,
    task_id: Any,
    attempt_epoch: int = 1,
    step_key_prefix: str = "openai-wrap",
    routing_policy: dict[str, Any] | None = None,
    extra_headers: dict[str, str] | None = None,
) -> _WrappedOpenAIClient:
    """3-line wrapper routing an existing OpenAI client's chat calls through `orbit-gateway`."""
    runner = OrbitOpenAIAgentsRunner(
        orbit_client,
        workflow_id=workflow_id,
        task_id=task_id,
        attempt_epoch=attempt_epoch,
        step_key_prefix=step_key_prefix,
        routing_policy=routing_policy,
        extra_headers=extra_headers,
    )
    return _WrappedOpenAIClient(client, runner)
