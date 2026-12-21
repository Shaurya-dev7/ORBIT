"""ORBIT Python Worker Process Runner (`python -m orbit_sdk.worker_runner`).

Connects to the Rust supervisor over Cross-Platform Local IPC (`ipc_v1`),
registers, emits periodic heartbeats, executes agent entrypoints inside an
isolated `TaskContext`, and reports completion or structured errors.

Supports two execution modes:
- Cold single-task mode: `--entrypoint <module:func>`
- Warm multiplexed pool mode: `--warm --max-concurrent <N>`
"""

from __future__ import annotations

import argparse
import contextlib
import importlib
import os
import sys
import threading
import traceback
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from datetime import UTC, datetime
from typing import Any
from uuid import UUID, uuid4

import httpx
import pydantic  # noqa: F401 - pre-imported for warm worker startup speed

from orbit_sdk.context import TaskContext, YieldForSync
from orbit_sdk.errors import OrbitError
from orbit_sdk.ipc import PROTOCOL_VERSION, IpcClient
from orbit_sdk.models import CheckpointDto, ExecutionMode, IpcEnvelope

_CACHE_LOCK = threading.Lock()
_ENTRYPOINT_CACHE: dict[str, Callable[[TaskContext], Any]] = {}


def _load_entrypoint(entrypoint: str) -> Callable[[TaskContext], Any]:
    with _CACHE_LOCK:
        cached = _ENTRYPOINT_CACHE.get(entrypoint)
        if cached is not None:
            return cached

    if "" not in sys.path:
        sys.path.insert(0, "")

    if ":" not in entrypoint:
        raise ValueError(f"entrypoint must have 'module:func' format, got {entrypoint!r}")
    mod_name, func_name = entrypoint.split(":", 1)
    mod = importlib.import_module(mod_name)
    fn = getattr(mod, func_name)

    with _CACHE_LOCK:
        _ENTRYPOINT_CACHE[entrypoint] = fn
    return fn  # type: ignore[no-any-return]


def _make_env(
    payload: dict[str, Any],
    *,
    task_id: UUID | None = None,
    attempt_epoch: int | None = None,
    traceparent: str | None = None,
) -> IpcEnvelope:
    req_id = uuid4()
    return IpcEnvelope(
        protocol_version=PROTOCOL_VERSION,
        request_id=req_id,
        correlation_id=req_id,
        task_id=task_id,
        attempt_epoch=attempt_epoch,
        traceparent=traceparent,
        sent_at=datetime.now(UTC),
        payload=payload,
    )


def _execute_dispatch(
    ipc: IpcClient,
    dispatch: IpcEnvelope,
    *,
    default_entrypoint: str | None = None,
    http_client: httpx.Client | None = None,
) -> None:
    payload = dispatch.payload
    task_id = UUID(str(payload["task_id"]))
    attempt_epoch = int(payload["attempt_epoch"])
    entrypoint = str(payload.get("entrypoint") or default_entrypoint or "")
    task_input = payload.get("input")
    raw_cps = payload.get("checkpoints", [])
    checkpoints = [CheckpointDto.model_validate(cp) for cp in raw_cps]
    exec_mode = ExecutionMode(payload.get("execution_mode", "live"))
    fork_after_step = payload.get("fork_after_step")
    dep_outputs = payload.get("dependency_outputs") or {}
    barrier_results = payload.get("barrier_results") or {}
    task_token = payload.get("task_token")
    traceparent = dispatch.traceparent

    ctx = TaskContext(
        ipc=ipc,
        task_id=task_id,
        attempt_epoch=attempt_epoch,
        task_input=task_input,
        checkpoints=checkpoints,
        execution_mode=exec_mode,
        fork_after_step=fork_after_step,
        traceparent=traceparent,
        dependency_outputs=dep_outputs,
        barrier_results=barrier_results,
        task_token=task_token,
        http_client=http_client,
    )

    try:
        fn = _load_entrypoint(entrypoint)
        result = fn(ctx)
        complete_env = _make_env(
            {
                "type": "task_complete",
                "output": result if result is not None else {},
            },
            task_id=task_id,
            attempt_epoch=attempt_epoch,
            traceparent=traceparent,
        )
        ipc.request(complete_env)
    except YieldForSync:
        # Task cleanly transitioned to WAITING_SYNC and freed worker slot
        return
    except OrbitError as exc:
        fail_env = _make_env(
            {
                "type": "task_fail",
                "code": exc.code,
                "message": str(exc),
                "retryable": exc.retryable,
            },
            task_id=task_id,
            attempt_epoch=attempt_epoch,
            traceparent=traceparent,
        )
        with contextlib.suppress(Exception):
            ipc.request(fail_env)
    except Exception as exc:
        fail_env = _make_env(
            {
                "type": "task_fail",
                "code": "PYTHON_WORKER_EXCEPTION",
                "message": f"{type(exc).__name__}: {exc}\n{traceback.format_exc()}",
                "retryable": False,
            },
            task_id=task_id,
            attempt_epoch=attempt_epoch,
            traceparent=traceparent,
        )
        with contextlib.suppress(Exception):
            ipc.request(fail_env)


def _run_cold(
    ipc_addr: str, worker_id: UUID, entrypoint: str, tags: list[str]
) -> None:
    with IpcClient(ipc_addr) as ipc:
        reg_env = _make_env(
            {
                "type": "worker_register",
                "worker_id": str(worker_id),
                "runtime": "python",
                "pid": os.getpid(),
                "capabilities": [],
                "max_concurrent_tasks": 1,
                "capabilities_tags": tags,
            }
        )
        ipc.request(reg_env)

        dispatch = ipc.recv_frame()
        if dispatch.payload.get("type") != "task_dispatch":
            raise RuntimeError(f"expected task_dispatch, got {dispatch.payload!r}")

        task_id = UUID(str(dispatch.payload["task_id"]))
        stop_hb = threading.Event()

        def _hb_loop() -> None:
            while not stop_hb.wait(1.0):
                try:
                    hb_env = _make_env(
                        {
                            "type": "worker_heartbeat",
                            "worker_id": str(worker_id),
                            "active_tasks": [str(task_id)],
                        },
                        task_id=task_id,
                    )
                    ipc.send_frame(hb_env)
                except Exception:
                    break

        hb_thread = threading.Thread(target=_hb_loop, daemon=True)
        hb_thread.start()
        try:
            _execute_dispatch(ipc, dispatch, default_entrypoint=entrypoint)
        finally:
            stop_hb.set()
            hb_thread.join(timeout=1.0)


def _run_warm(
    ipc_addr: str, worker_id: UUID, max_concurrent: int, tags: list[str]
) -> None:
    with IpcClient(ipc_addr) as ipc, httpx.Client(timeout=30.0) as http_client:
        inbound = ipc.start_reader()

        reg_env = _make_env(
            {
                "type": "worker_register",
                "worker_id": str(worker_id),
                "runtime": "python",
                "pid": os.getpid(),
                "capabilities": [],
                "max_concurrent_tasks": max_concurrent,
                "capabilities_tags": tags,
            }
        )
        ipc.request(reg_env)

        active_lock = threading.Lock()
        active_tasks: dict[UUID, int] = {}
        stop_hb = threading.Event()

        def _hb_loop() -> None:
            while not stop_hb.wait(1.0):
                try:
                    with active_lock:
                        tids = [str(tid) for tid in active_tasks]
                    hb_env = _make_env(
                        {
                            "type": "worker_heartbeat",
                            "worker_id": str(worker_id),
                            "active_tasks": tids,
                        }
                    )
                    ipc.send_frame(hb_env)
                except Exception:
                    break

        hb_thread = threading.Thread(target=_hb_loop, name="orbit-warm-hb", daemon=True)
        hb_thread.start()

        def _run_one(dispatch: IpcEnvelope) -> None:
            tid = UUID(str(dispatch.payload["task_id"]))
            try:
                _execute_dispatch(ipc, dispatch, http_client=http_client)
            finally:
                with active_lock:
                    active_tasks.pop(tid, None)

        try:
            with ThreadPoolExecutor(
                max_workers=max_concurrent, thread_name_prefix="orbit-task"
            ) as pool:
                while True:
                    env = inbound.get()
                    if env is None:
                        break
                    msg_type = env.payload.get("type")
                    if msg_type == "worker_shutdown":
                        break
                    if msg_type == "task_dispatch":
                        tid = UUID(str(env.payload["task_id"]))
                        epoch = int(env.payload["attempt_epoch"])
                        with active_lock:
                            active_tasks[tid] = epoch
                        pool.submit(_run_one, env)
                    elif msg_type == "task_cancel":
                        # Cooperative cancel notice; supervisor handles OS kill past grace
                        continue
        finally:
            stop_hb.set()
            hb_thread.join(timeout=1.0)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description="ORBIT Python Worker Runner")
    parser.add_argument("--entrypoint", help="Python callable module:func (cold single-task mode)")
    parser.add_argument("--warm", action="store_true", help="Run as persistent warm pool worker")
    parser.add_argument(
        "--max-concurrent",
        type=int,
        default=8,
        help="Max concurrent tasks in warm pool mode",
    )
    parser.add_argument(
        "--tags",
        default="",
        help="Comma-separated worker capability/placement tags (or ORBIT_WORKER_TAGS env)",
    )
    args = parser.parse_args(argv)

    raw_tags = args.tags or os.environ.get("ORBIT_WORKER_TAGS", "")
    tags = [t.strip() for t in raw_tags.split(",") if t.strip()]

    ipc_addr = os.environ["ORBIT_IPC_ADDR"]
    worker_id = UUID(os.environ["ORBIT_WORKER_ID"])

    if args.warm:
        _run_warm(ipc_addr, worker_id, max(1, args.max_concurrent), tags)
    else:
        if not args.entrypoint:
            parser.error("--entrypoint is required unless --warm is specified")
        _run_cold(ipc_addr, worker_id, args.entrypoint, tags)


if __name__ == "__main__":
    main()
