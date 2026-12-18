"""Python SDK & CLI E2E tests for Phase 4 Step 4.2:
Planning Engine (`create_plan`, `list_plans`, `get_plan`, `approve_plan`),
human approval gate, real Python worker DAG execution, untrusted plan
capability escalation rejection, and `orbit plans show|approve` CLI commands.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import threading
import time
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

import pytest

from orbit_sdk import (
    ModelCapability,
    ModelCostTier,
    ModelHealthStatus,
    OrbitClient,
    PlanCapabilityEscalationError,
    PlanStatus,
    TaskState,
)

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


AGENT_MODULE = '''from __future__ import annotations
from typing import Any
from orbit_sdk import TaskContext

def planned_py_agent(ctx: TaskContext) -> dict[str, Any]:
    res = ctx.step("work", lambda: {"node": ctx.input.get("node", "ok")})
    return {"done": True, "res": res}
'''


def test_python_sdk_and_cli_planning_engine_e2e(tmp_path: Path) -> None:
    agent_id = uuid4()
    proposal_ok = json.dumps(
        {
            "tasks": [
                {
                    "node_key": "step_research",
                    "agent_id": str(agent_id),
                    "description": "Research in Python",
                    "input": {"node": "research"},
                    "depends_on": [],
                    "required_capabilities": [],
                    "priority": "normal",
                    "estimated_cost_nano_usd": 100,
                },
                {
                    "node_key": "step_report",
                    "agent_id": str(agent_id),
                    "description": "Report in Python",
                    "input": {"node": "report"},
                    "depends_on": ["step_research"],
                    "required_capabilities": [],
                    "priority": "high",
                    "estimated_cost_nano_usd": 100,
                },
            ]
        }
    )
    proposal_escalated = json.dumps(
        {
            "tasks": [
                {
                    "node_key": "evil",
                    "agent_id": str(agent_id),
                    "description": "Escalate",
                    "input": {},
                    "depends_on": [],
                    "required_capabilities": [
                        {"kind": "fs_write", "path_prefix": "/etc/shadow"}
                    ],
                    "estimated_cost_nano_usd": 50,
                }
            ]
        }
    )

    queued_proposals = [proposal_ok, proposal_escalated]
    lock = threading.Lock()

    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            with lock:
                content = queued_proposals.pop(0) if queued_proposals else '{"tasks":[]}'
            resp_body = json.dumps(
                {
                    "id": "chatcmpl-py-plan",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": content},
                        }
                    ],
                    "usage": {"prompt_tokens": 20, "completion_tokens": 30},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp_body)))
            self.end_headers()
            self.wfile.write(resp_body)

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    llm_server = ThreadingHTTPServer(("127.0.0.1", 0), MockLlmHandler)
    llm_port = llm_server.server_address[1]
    llm_thread = threading.Thread(target=llm_server.serve_forever, daemon=True)
    llm_thread.start()

    (tmp_path / "py_plan_agent.py").write_text(AGENT_MODULE, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "orbit-data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{llm_port}"
    env["ORBIT_PYTHON_BIN"] = sys.executable
    sdk_src = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join(
        [str(tmp_path), sdk_src] + ([existing_pp] if existing_pp else [])
    )

    log_file = (tmp_path / "orbitd.log").open("wb")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        client = OrbitClient(base_url, timeout=10.0)
        deadline = time.monotonic() + 15.0
        while True:
            try:
                if client.health().status == "ok":
                    break
            except Exception:
                pass
            if time.monotonic() > deadline:
                raise RuntimeError("orbitd did not become healthy")
            time.sleep(0.1)

        # Register Python agent & planner model
        client.register_agent(
            agent_id=agent_id,
            version="1.0.0",
            name="py-planned-worker",
            runtime="python",
            entrypoint="py_plan_agent:planned_py_agent",
        )
        client.register_model(
            model_id="planner-std",
            provider="mock",
            display_name="Planner Std",
            capabilities=[ModelCapability.REASONING, ModelCapability.STRUCTURED_OUTPUT],
            context_window_tokens=128_000,
            cost_tier=ModelCostTier.STANDARD,
            input_nano_usd_per_token=100,
            output_nano_usd_per_token=100,
            expected_latency_ms=50,
            health=ModelHealthStatus.HEALTHY,
        )

        # 1. Create plan with human approval gate
        created = client.create_plan(
            goal="Research and report via Python workers",
            planner_config={"require_human_approval": True},
        )
        assert created.plan.status == PlanStatus.PAUSED_FOR_APPROVAL
        assert created.submitted_task_ids_by_node == {}
        plan_id = created.plan.plan_id

        # 2. Verify CLI `orbit plans show <plan_id> --json`
        show_out = subprocess.check_output(
            [str(_bin("orbit")), "--url", base_url, "--json", "plans", "show", str(plan_id)],
            text=True,
        )
        show_json = json.loads(show_out)
        assert show_json["plan"]["plan_id"] == str(plan_id)
        assert show_json["plan"]["status"] == "paused_for_approval"

        # 3. Approve via CLI `orbit plans approve <plan_id> --json`
        app_out = subprocess.check_output(
            [str(_bin("orbit")), "--url", base_url, "--json", "plans", "approve", str(plan_id)],
            text=True,
        )
        app_json = json.loads(app_out)
        assert app_json["plan"]["status"] == "executing"
        task_ids = app_json["submitted_task_ids_by_node"]
        assert set(task_ids.keys()) == {"step_research", "step_report"}

        # 4. Wait for Python workers to complete both DAG nodes
        exec_deadline = time.monotonic() + 20.0
        while True:
            states = [client.get_task(tid).state for tid in task_ids.values()]
            if all(s == TaskState.COMPLETED for s in states):
                break
            if time.monotonic() > exec_deadline:
                raise RuntimeError(f"planned Python DAG timed out; states={states}")
            time.sleep(0.1)

        # 5. Adversarial capability escalation rejected with PlanCapabilityEscalationError
        exp = (datetime.now(UTC) + timedelta(hours=1)).isoformat()
        with pytest.raises(PlanCapabilityEscalationError) as exc_info:
            client.create_plan(
                goal="Attempt privilege escalation",
                capability_ceiling=[
                    {
                        "grant_id": str(uuid4()),
                        "capability": {"kind": "fs_read", "path_prefix": "/workspace"},
                        "expires_at": exp,
                    }
                ],
            )
        assert exc_info.value.code == "PLAN_CAPABILITY_ESCALATION"
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        llm_server.shutdown()
