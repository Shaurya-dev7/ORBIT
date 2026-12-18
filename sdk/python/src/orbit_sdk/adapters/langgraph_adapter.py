"""LangGraph durable bridge backed by ORBIT's CAS Blackboard and `ctx.step` checkpoints."""

from __future__ import annotations

import contextvars
import inspect
from collections.abc import AsyncIterator, Callable, Iterator
from dataclasses import dataclass, field
from typing import Any, Protocol, runtime_checkable
from uuid import UUID, uuid4

from orbit_sdk.context import TaskContext
from orbit_sdk.errors import StateNotFoundError
from orbit_sdk.models import StateScope

_CURRENT_CTX: contextvars.ContextVar[TaskContext | None] = contextvars.ContextVar(
    "orbit_langgraph_ctx", default=None
)


@dataclass
class CheckpointTuple:
    """Structural equivalent of `langgraph.checkpoint.base.CheckpointTuple`."""

    config: dict[str, Any]
    checkpoint: dict[str, Any]
    metadata: dict[str, Any] = field(default_factory=dict)
    parent_config: dict[str, Any] | None = None
    pending_writes: list[tuple[str, str, Any]] | None = None


@runtime_checkable
class CompiledGraphProtocol(Protocol):
    """Duck-typed protocol matching LangGraph `CompiledStateGraph`."""

    def invoke(self, input: Any, config: dict[str, Any] | None = None) -> Any: ...


class OrbitLangGraphCheckpointer:
    """LangGraph-compatible checkpointer backed 100% by ORBIT's Versioned Shared Blackboard."""

    def __init__(
        self,
        ctx: TaskContext,
        *,
        scope_id: str | UUID | None = None,
    ) -> None:
        self._ctx = ctx
        self._scope_id = str(scope_id or ctx.task_id)

    def _thread_id(self, config: dict[str, Any]) -> str:
        cfg = config.get("configurable") or {}
        return str(cfg.get("thread_id") or "default")

    def _safe_key(self, raw: str) -> str:
        return raw.replace(":", "_").replace("/", "_")

    def _read_version_and_value(self, key: str) -> tuple[int, Any | None]:
        try:
            entry = self._ctx.state_read(StateScope.WORKFLOW, self._scope_id, key)
            return entry.version, entry.value
        except StateNotFoundError:
            return 0, None

    def put(
        self,
        config: dict[str, Any],
        checkpoint: dict[str, Any],
        metadata: dict[str, Any],
        new_versions: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        thread_id = self._thread_id(config)
        cp_id = str(checkpoint.get("id") or uuid4())
        cp_key = self._safe_key(f"lg_{thread_id}_cp_{cp_id}")
        latest_key = self._safe_key(f"lg_{thread_id}_latest")
        history_key = self._safe_key(f"lg_{thread_id}_history")

        record = {
            "config": {
                "configurable": {
                    "thread_id": thread_id,
                    "checkpoint_id": cp_id,
                }
            },
            "checkpoint": checkpoint,
            "metadata": metadata,
            "new_versions": new_versions or {},
            "parent_config": config,
        }
        ver, _ = self._read_version_and_value(cp_key)
        self._ctx.state_write(
            StateScope.WORKFLOW, self._scope_id, cp_key, record, expected_version=ver
        )

        l_ver, _ = self._read_version_and_value(latest_key)
        self._ctx.state_write(
            StateScope.WORKFLOW, self._scope_id, latest_key, record, expected_version=l_ver
        )

        h_ver, hist_val = self._read_version_and_value(history_key)
        history: list[str] = list(hist_val) if isinstance(hist_val, list) else []
        if cp_id not in history:
            history.append(cp_id)
        self._ctx.state_write(
            StateScope.WORKFLOW, self._scope_id, history_key, history, expected_version=h_ver
        )
        return record["config"]

    def get_tuple(self, config: dict[str, Any]) -> CheckpointTuple | None:
        thread_id = self._thread_id(config)
        cfg = config.get("configurable") or {}
        cp_id = cfg.get("checkpoint_id")
        key = (
            self._safe_key(f"lg_{thread_id}_cp_{cp_id}")
            if cp_id
            else self._safe_key(f"lg_{thread_id}_latest")
        )
        _, rec = self._read_version_and_value(key)
        if not isinstance(rec, dict):
            return None

        writes_key = self._safe_key(f"lg_{thread_id}_writes")
        _, writes_val = self._read_version_and_value(writes_key)
        pending = [tuple(w) for w in writes_val] if isinstance(writes_val, list) else None
        return CheckpointTuple(
            config=rec.get("config") or config,
            checkpoint=rec.get("checkpoint") or {},
            metadata=rec.get("metadata") or {},
            parent_config=rec.get("parent_config"),
            pending_writes=pending,
        )

    def list(
        self,
        config: dict[str, Any] | None,
        *,
        filter: dict[str, Any] | None = None,
        before: dict[str, Any] | None = None,
        limit: int | None = None,
    ) -> Iterator[CheckpointTuple]:
        del filter, before
        if config is None:
            return
        thread_id = self._thread_id(config)
        history_key = self._safe_key(f"lg_{thread_id}_history")
        _, hist_val = self._read_version_and_value(history_key)
        if not isinstance(hist_val, list):
            return
        items = list(reversed(hist_val))
        if limit is not None:
            items = items[:limit]
        for cp_id in items:
            tup = self.get_tuple(
                {"configurable": {"thread_id": thread_id, "checkpoint_id": cp_id}}
            )
            if tup is not None:
                yield tup

    def put_writes(
        self,
        config: dict[str, Any],
        writes: list[tuple[str, Any]],
        task_id: str = "",
    ) -> None:
        thread_id = self._thread_id(config)
        writes_key = self._safe_key(f"lg_{thread_id}_writes")
        ver, existing = self._read_version_and_value(writes_key)
        current: list[list[Any]] = list(existing) if isinstance(existing, list) else []
        for channel, val in writes:
            current.append([task_id, channel, val])
        self._ctx.state_write(
            StateScope.WORKFLOW, self._scope_id, writes_key, current, expected_version=ver
        )

    async def aput(
        self,
        config: dict[str, Any],
        checkpoint: dict[str, Any],
        metadata: dict[str, Any],
        new_versions: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        return self.put(config, checkpoint, metadata, new_versions)

    async def aget_tuple(self, config: dict[str, Any]) -> CheckpointTuple | None:
        return self.get_tuple(config)

    async def alist(
        self,
        config: dict[str, Any] | None,
        *,
        filter: dict[str, Any] | None = None,
        before: dict[str, Any] | None = None,
        limit: int | None = None,
    ) -> AsyncIterator[CheckpointTuple]:
        for item in self.list(config, filter=filter, before=before, limit=limit):
            yield item

    async def aput_writes(
        self,
        config: dict[str, Any],
        writes: list[tuple[str, Any]],
        task_id: str = "",
    ) -> None:
        self.put_writes(config, writes, task_id=task_id)


def orbit_langgraph_node(
    step_key: str | None = None,
    *,
    use_context_builder: bool = False,
) -> Callable[[Callable[..., dict[str, Any]]], Callable[..., dict[str, Any]]]:
    """Decorator wrapping a LangGraph node in a durable `ctx.step(...)` checkpoint."""
    del use_context_builder

    def _decorator(fn: Callable[..., dict[str, Any]]) -> Callable[..., dict[str, Any]]:
        resolved_key = step_key or f"lg_node:{fn.__name__}"
        sig = inspect.signature(fn)
        accepts_ctx = len(sig.parameters) >= 2

        def _wrapped(
            state: dict[str, Any], ctx: TaskContext | None = None
        ) -> dict[str, Any]:
            active_ctx = ctx or _CURRENT_CTX.get()
            if active_ctx is None:
                return fn(state) if not accepts_ctx else fn(state, None)

            def _run() -> dict[str, Any]:
                if accepts_ctx:
                    return fn(state, active_ctx)
                return fn(state)

            return active_ctx.step(resolved_key, _run, request_payload=state)

        _wrapped.__name__ = fn.__name__
        _wrapped.__orbit_step_key__ = resolved_key  # type: ignore[attr-defined]
        return _wrapped

    return _decorator


class OrbitCompiledGraph:
    """Lightweight compiled graph matching LangGraph's `.invoke(state, config=...)`."""

    def __init__(
        self,
        *,
        nodes: dict[str, Callable[..., dict[str, Any]]],
        edges: dict[str, str],
        conditional_edges: dict[str, tuple[Callable[[dict[str, Any]], str], dict[str, str]]],
        entry_point: str,
        checkpointer: OrbitLangGraphCheckpointer | None = None,
    ) -> None:
        self._nodes = nodes
        self._edges = edges
        self._conditional_edges = conditional_edges
        self._entry_point = entry_point
        self.checkpointer = checkpointer

    def invoke(
        self,
        initial_state: dict[str, Any],
        config: dict[str, Any] | None = None,
        *,
        ctx: TaskContext | None = None,
    ) -> dict[str, Any]:
        cfg = config or {"configurable": {"thread_id": "default"}}
        state = dict(initial_state)
        current: str | None = self._entry_point
        step_idx = 0
        while current is not None and current != "__end__":
            node_fn = self._nodes[current]
            sig = inspect.signature(node_fn)
            delta = node_fn(state, ctx) if len(sig.parameters) >= 2 else node_fn(state)
            if isinstance(delta, dict):
                state.update(delta)
            step_idx += 1
            if self.checkpointer is not None:
                self.checkpointer.put(
                    cfg,
                    {
                        "id": f"cp-{step_idx}-{current}",
                        "channel_values": dict(state),
                    },
                    {"node": current, "step": step_idx},
                )
            if current in self._conditional_edges:
                router_fn, mapping = self._conditional_edges[current]
                branch = router_fn(state)
                current = mapping.get(branch, branch)
            else:
                current = self._edges.get(current)
        return state


class OrbitStateGraph:
    """Minimal LangGraph-compatible `StateGraph` builder requiring zero external deps."""

    def __init__(self) -> None:
        self._nodes: dict[str, Callable[..., dict[str, Any]]] = {}
        self._edges: dict[str, str] = {}
        self._conditional_edges: dict[
            str, tuple[Callable[[dict[str, Any]], str], dict[str, str]]
        ] = {}
        self._entry_point: str | None = None

    def add_node(self, name: str, fn: Callable[..., dict[str, Any]]) -> OrbitStateGraph:
        self._nodes[name] = fn
        return self

    def set_entry_point(self, name: str) -> OrbitStateGraph:
        self._entry_point = name
        return self

    def add_edge(self, source: str, target: str) -> OrbitStateGraph:
        self._edges[source] = target
        return self

    def add_conditional_edges(
        self,
        source: str,
        router_fn: Callable[[dict[str, Any]], str],
        mapping: dict[str, str],
    ) -> OrbitStateGraph:
        self._conditional_edges[source] = (router_fn, mapping)
        return self

    def compile(
        self, *, checkpointer: OrbitLangGraphCheckpointer | None = None
    ) -> OrbitCompiledGraph:
        entry = self._entry_point or next(iter(self._nodes))
        return OrbitCompiledGraph(
            nodes=dict(self._nodes),
            edges=dict(self._edges),
            conditional_edges=dict(self._conditional_edges),
            entry_point=entry,
            checkpointer=checkpointer,
        )


class OrbitLangGraphRunner:
    """Executes a compiled LangGraph (or `OrbitStateGraph`) inside an ORBIT `TaskContext`."""

    def __init__(
        self,
        graph: CompiledGraphProtocol | OrbitStateGraph,
        ctx: TaskContext,
        *,
        checkpointer: OrbitLangGraphCheckpointer | None = None,
    ) -> None:
        self._ctx = ctx
        self.checkpointer = checkpointer or OrbitLangGraphCheckpointer(ctx)
        if isinstance(graph, OrbitStateGraph):
            self._compiled: CompiledGraphProtocol = graph.compile(
                checkpointer=self.checkpointer
            )
        else:
            self._compiled = graph

    def invoke(
        self,
        initial_state: dict[str, Any],
        *,
        thread_id: str = "default",
        config: dict[str, Any] | None = None,
    ) -> Any:
        merged_cfg = dict(config or {})
        merged_cfg.setdefault("configurable", {})
        merged_cfg["configurable"].setdefault("thread_id", thread_id)
        tok = _CURRENT_CTX.set(self._ctx)
        try:
            if isinstance(self._compiled, OrbitCompiledGraph):
                return self._compiled.invoke(initial_state, merged_cfg, ctx=self._ctx)
            return self._compiled.invoke(initial_state, config=merged_cfg)
        finally:
            _CURRENT_CTX.reset(tok)
