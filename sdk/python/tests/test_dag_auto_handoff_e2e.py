"""Python SDK E2E test for Phase P2:
Managed DAG Edge Auto-Context Injection (`research_task -> coder_task`) + Crash Recovery.
Proves:
- `research_task` completes and writes findings once.
- `coder_task` auto-wakes and sees `ctx.parent_handoff` with zero manual `ctx.build_context()`.
- `coder_task` crashes on `epoch=1` (`os._exit(1)`) and recovers on `epoch=2` with identical
  `ctx.parent_handoff` while `research_task` executes strictly once (`$0.00` parent replay).
"""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from uuid import uuid4

from orbit_sdk import DagFailurePolicy, DagNodeSpec, OrbitClient, TaskState

REPO_ROOT = Path(__file__).resolve().parents[3]


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _bin(name: str) -> Path:
    exe = f"{name}.exe" if sys.platform == "win32" else name
    candidate = REPO_ROOT / "target" / "debug" / exe
    if not candidate.exists():
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --bin orbitd --bin orbit` before pytest"
        )
    return candidate


DAG_AGENTS = '''from __future__ import annotations
import os
from pathlib import Path
from typing import Any
from orbit_sdk import TaskContext

def research_agent(ctx: TaskContext) -> dict[str, Any]:
    counter = Path(str(ctx.input["counter_file"]))
    prev = int(counter.read_text(encoding="utf-8")) if counter.exists() else 0
    counter.write_text(str(prev + 1), encoding="utf-8")
    return {
        "finding": "Use RAII BudgetReservationGuard",
        "confidence": 0.99,
    }

def coder_agent(ctx: TaskContext) -> dict[str, Any]:
    handoff = ctx.parent_handoff
    assert handoff is not None, "expected auto-injected ctx.parent_handoff"
    parents = handoff.get("parents", [])
    assert len(parents) == 1
    assert "RAII BudgetReservationGuard" in parents[0]["summary"]

    crash_marker = Path(str(ctx.input["crash_once_file"]))
    if not crash_marker.exists():
        crash_marker.write_text("crashed_epoch_1", encoding="utf-8")
        os._exit(1)

    return {
        "epoch": ctx.attempt_epoch,
        "handoff_version": handoff.get("version"),
        "parent_summary": parents[0]["summary"],
        "implemented": True,
    }
'''


def test_python_dag_auto_handoff_and_crash_recovery(tmp_path: Path) -> None:
    agent_dir = tmp_path / "agents"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "dag_handoff_agents.py").write_text(DAG_AGENTS, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    sdk_src = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join(
        [str(agent_dir), sdk_src] + ([existing_pp] if existing_pp else [])
    )

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        with OrbitClient(base_url=base_url) as client:
            deadline = time.monotonic() + 15.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    pass
                assert time.monotonic() < deadline, "orbitd failed to start"
                time.sleep(0.05)

            res_id = uuid4()
            coder_id = uuid4()
            wf_id = uuid4()
            client.register_agent(
                agent_id=res_id,
                version="1.0.0",
                name="py-dag-researcher",
                runtime="python",
                entrypoint="dag_handoff_agents:research_agent",
            )
            client.register_agent(
                agent_id=coder_id,
                version="1.0.0",
                name="py-dag-coder",
                runtime="python",
                entrypoint="dag_handoff_agents:coder_agent",
            )

            counter_file = tmp_path / "research_runs.txt"
            crash_once_file = tmp_path / "crash_once.txt"

            dag_res = client.submit_dag(
                workflow_id=wf_id,
                failure_policy=DagFailurePolicy.FAIL_FAST,
                nodes=[
                    DagNodeSpec(
                        node_key="research",
                        agent_id=res_id,
                        agent_version="1.0.0",
                        input={"counter_file": str(counter_file)},
                    ),
                    DagNodeSpec(
                        node_key="coder",
                        agent_id=coder_id,
                        agent_version="1.0.0",
                        depends_on=["research"],
                        input={"crash_once_file": str(crash_once_file)},
                    ),
                ],
            )
            coder_tid = dag_res.task_ids_by_node["coder"]

            wait_dl = time.monotonic() + 25.0
            while True:
                cur = client.get_task(coder_tid)
                if cur.state == TaskState.COMPLETED:
                    break
                assert cur.state not in (TaskState.FAILED, TaskState.CANCELLED), (
                    f"coder_task failed unexpectedly: {cur}"
                )
                assert time.monotonic() < wait_dl, f"coder_task timed out: {cur}"
                time.sleep(0.1)

            assert cur.attempt_epoch >= 2
            assert int(counter_file.read_text(encoding="utf-8")) == 1
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
