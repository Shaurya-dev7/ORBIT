"""End-to-end Python SDK + `orbit steer` CLI test for live steering and Safety Shield telemetry."""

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

import httpx

from orbit_sdk import OrbitClient, TaskPriority, TaskState
from orbit_sdk.models import CapabilityGrantDto

REPO_ROOT = Path(__file__).resolve().parents[3]


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _bin_path(name: str) -> Path:
    exe = f"{name}.exe" if sys.platform == "win32" else name
    candidate = REPO_ROOT / "target" / "debug" / exe
    if not candidate.exists():
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --bin orbitd --bin orbit` first"
        )
    return candidate


AGENT_CODE = """
import time
from pathlib import Path
from orbit_sdk import TaskContext

def steered_agent(ctx: TaskContext):
    gate = Path(ctx.input["gate_path"])
    deadline = time.monotonic() + 8.0
    while not gate.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    r1 = ctx.llm("step_1", "gpt-4o-mini", [{"role": "user", "content": "start"}], max_tokens=32)
    return {"reply": r1["choices"][0]["message"]["content"]}
"""


def _wait_terminal(client: OrbitClient, task_id, timeout: float = 15.0):
    deadline = time.monotonic() + timeout
    while True:
        task = client.get_task(task_id)
        if task.state in (
            TaskState.COMPLETED,
            TaskState.FAILED,
            TaskState.CANCELLED,
            TaskState.PAUSED,
        ):
            return task
        assert time.monotonic() < deadline, f"timed out waiting for {task_id}: {task.state}"
        time.sleep(0.05)


def test_python_steer_sdk_cli_and_analytics_e2e(tmp_path: Path) -> None:
    seen_bodies: list[dict] = []

    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            body = json.loads(raw.decode("utf-8"))
            seen_bodies.append(body)
            resp = json.dumps(
                {
                    "id": f"chatcmpl-{len(seen_bodies)}",
                    "choices": [
                        {
                            "index": 0,
                            "finish_reason": "stop",
                            "message": {"role": "assistant", "content": "pivoted ok"},
                        }
                    ],
                    "usage": {"prompt_tokens": 20, "completion_tokens": 10},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp)))
            self.end_headers()
            self.wfile.write(resp)

        def log_message(self, format: str, *args: object) -> None:
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), MockLlmHandler)
    mock_port = mock_srv.server_address[1]
    threading.Thread(target=mock_srv.serve_forever, daemon=True).start()

    agent_dir = tmp_path / "agent_mod"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "steered_mod.py").write_text(AGENT_CODE, encoding="utf-8")
    gate_file = tmp_path / "go.flag"

    orbit_port = _free_port()
    bind_addr = f"127.0.0.1:{orbit_port}"
    base_url = f"http://{bind_addr}"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit_data")
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{mock_port}"
    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join([p for p in (str(agent_dir), sdk_dir, existing_pp) if p])

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_bin_path("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        with OrbitClient(base_url, timeout=10.0) as client:
            deadline = time.monotonic() + 10.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(0.05)

            agent_id = uuid4()
            expires = datetime.now(UTC) + timedelta(hours=1)
            cap = CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "llm", "model": "gpt-4o-mini"},
                expires_at=expires,
            )
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="steered-py-agent",
                runtime="python",
                entrypoint="steered_mod:steered_agent",
                capability_ceiling=[cap],
            )
            task = client.submit_task(
                agent_id=agent_id,
                agent_version="1.0.0",
                workflow_id=uuid4(),
                idempotency_key=f"steer-{uuid4()}",
                priority=TaskPriority.NORMAL,
                input_data={"gate_path": str(gate_file)},
                requested_capabilities=[cap],
            )

            # 1. Enqueue via Python SDK
            d1 = client.steer_task(task.task_id, "Pivot to strategy B")
            assert d1.status == "pending"
            assert d1.message == "Pivot to strategy B"

            # 2. Enqueue via `orbit steer <task_id> <msg> --json` CLI
            cli_res = subprocess.run(
                [
                    str(_bin_path("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "steer",
                    str(task.task_id),
                    "Keep JSON concise",
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            cli_json = json.loads(cli_res.stdout)
            assert cli_json["status"] == "pending"
            assert cli_json["message"] == "Keep JSON concise"

            pending_list = client.list_steering(task.task_id)
            assert len(pending_list.directives) == 2

            # Release the agent so it executes ctx.llm(...)
            gate_file.write_text("go", encoding="utf-8")
            done = _wait_terminal(client, task.task_id, timeout=15.0)
            assert done.state == TaskState.COMPLETED

            assert len(seen_bodies) == 1
            msgs_text = json.dumps(seen_bodies[0]["messages"])
            assert "<system-reminder>" in msgs_text
            assert "Pivot to strategy B" in msgs_text
            assert "Keep JSON concise" in msgs_text

            consumed_list = client.list_steering(task.task_id)
            assert all(d.status == "consumed" for d in consumed_list.directives)

            ts_resp = httpx.get(f"{base_url}/v1/analytics/timeseries?range=24h", timeout=5.0)
            ts_resp.raise_for_status()
            shield = ts_resp.json()["safety_shield"]
            assert shield["steering_interventions"] >= 2
    finally:
        mock_srv.shutdown()
        mock_srv.server_close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        log_file.close()
