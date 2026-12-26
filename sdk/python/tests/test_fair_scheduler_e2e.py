"""Python SDK E2E tests for deadlines, placement tags, backpressure 429, and scheduler metrics."""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import time
from datetime import UTC, datetime, timedelta
from pathlib import Path
from uuid import uuid4

import pytest

from orbit_sdk import BackpressureError, OrbitClient, TaskPriority, TaskState

REPO_ROOT = Path(__file__).resolve().parents[3]


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _orbitd_bin() -> Path:
    name = "orbitd.exe" if sys.platform == "win32" else "orbitd"
    candidate = REPO_ROOT / "target" / "debug" / name
    if not candidate.exists():
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --workspace` before pytest"
        )
    return candidate


def test_python_scheduler_tags_deadlines_and_backpressure_e2e(tmp_path: Path) -> None:
    agent_file = tmp_path / "sched_probe.py"
    agent_file.write_text(
        '''from __future__ import annotations
import time
from typing import Any
from orbit_sdk import TaskContext

def run(ctx: TaskContext) -> dict[str, Any]:
    delay = float(ctx.input.get("sleep_s", 0.0))
    if delay > 0:
        time.sleep(delay)
    return {"tag_ok": True, "label": ctx.input.get("label")}
''',
        encoding="utf-8",
    )

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "1"
    env["ORBIT_MAX_WORKFLOW_CONCURRENCY"] = "1"
    env["ORBIT_MAX_QUEUE_DEPTH"] = "2"
    env["ORBIT_WORKER_TAGS"] = "python,gpu"

    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    parts = [str(tmp_path), sdk_dir]
    if existing_pp:
        parts.append(existing_pp)
    env["PYTHONPATH"] = os.pathsep.join(parts)

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_orbitd_bin())],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )

    try:
        with OrbitClient(base_url=base_url, timeout=10.0) as client:
            deadline = time.monotonic() + 10.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    pass
                assert time.monotonic() < deadline
                time.sleep(0.05)

            agent_id = uuid4()
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="sched-probe",
                runtime="python",
                entrypoint="sched_probe:run",
            )

            wf_id = uuid4()
            # 1. Tagged + deadline task runs cleanly on worker tagged "python,gpu"
            due = datetime.now(UTC) + timedelta(seconds=15)
            tagged = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key="tagged-1",
                input_data={"label": "gpu-job"},
                priority=TaskPriority.NORMAL,
                deadline_at=due,
                required_tags=["gpu"],
            )
            assert tagged.required_tags == ["gpu"]
            assert tagged.deadline_at is not None

            wait_dl = time.monotonic() + 15.0
            while True:
                cur = client.get_task(tagged.task_id)
                if cur.state == TaskState.COMPLETED:
                    break
                assert cur.state != TaskState.FAILED
                assert time.monotonic() < wait_dl
                time.sleep(0.05)
            assert cur.output is not None
            assert cur.output["label"] == "gpu-job"

            # 2. Saturate concurrency=1 + max_queue_depth=2 -> 3rd queued raises BackpressureError
            blocker = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key="bp-block",
                input_data={"sleep_s": 0.6},
            )
            dl2 = time.monotonic() + 5.0
            while client.get_task(blocker.task_id).state != TaskState.RUNNING:
                assert time.monotonic() < dl2
                time.sleep(0.01)

            client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key="bp-q-1",
                input_data={"sleep_s": 0.3},
            )
            client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key="bp-q-2",
                input_data={"sleep_s": 0.3},
            )

            with pytest.raises(BackpressureError) as exc_info:
                client.submit_task(
                    workflow_id=wf_id,
                    agent_id=agent_id,
                    agent_version="1.0.0",
                    idempotency_key="bp-q-overflow",
                    input_data={"label": "overflow"},
                )
            assert exc_info.value.code == "BACKPRESSURE"
            assert exc_info.value.retryable is True

            metrics = client.get_metrics()
            assert metrics.backpressure_rejections_total >= 1
            assert metrics.queue_depth == 2
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        log_file.close()
