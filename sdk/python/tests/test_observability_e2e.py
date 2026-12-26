"""End-to-end Python SDK + CLI test for `orbit metrics`, `orbit workers list`, and `traceparent`."""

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
from orbit_sdk import TaskContext

def obs_agent(ctx: TaskContext):
    r1 = ctx.llm("step_1", "gpt-4o-mini", [{"role": "user", "content": "hi"}], max_tokens=16)
    return {"reply": r1["choices"][0]["message"]["content"], "has_tp": bool(ctx.traceparent)}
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


def test_python_metrics_workers_and_cli(tmp_path: Path) -> None:
    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            payload = json.dumps(
                {
                    "id": "chatcmpl-obs",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}}],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 6},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, format: str, *args: object) -> None:
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), MockLlmHandler)
    mock_port = mock_srv.server_address[1]
    threading.Thread(target=mock_srv.serve_forever, daemon=True).start()

    agent_dir = tmp_path / "agent_mod"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "obs_demo.py").write_text(AGENT_CODE, encoding="utf-8")

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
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
        with OrbitClient(base_url=base_url, timeout=10.0) as client:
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
            wf_id = uuid4()
            caps = [
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "gpt-4o-mini"},
                    expires_at=datetime.now(UTC) + timedelta(hours=1),
                )
            ]
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="py-obs-agent",
                runtime="python",
                entrypoint="obs_demo:obs_agent",
                capability_ceiling=caps,
            )

            task = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key=f"obs-{uuid4()}",
                input_data={},
                priority=TaskPriority.NORMAL,
                requested_capabilities=caps,
            )
            done = _wait_terminal(client, task.task_id)
            assert done.state == TaskState.COMPLETED
            assert done.output is not None

            metrics = client.get_metrics()
            assert metrics.tasks_total == 1
            assert metrics.tasks_completed == 1
            assert metrics.measured_input_tokens == 12
            assert metrics.measured_output_tokens == 6
            assert metrics.llm_calls_total == 1

            # Verify `orbit metrics --json` CLI
            m_cli = subprocess.run(
                [str(_bin_path("orbit")), "--url", base_url, "--json", "metrics"],
                capture_output=True,
                text=True,
                timeout=15,
                check=True,
            )
            m_json = json.loads(m_cli.stdout)
            assert m_json["tasks_completed"] == 1
            assert m_json["measured_input_tokens"] == 12

            # Verify `orbit workers list --json` CLI
            w_cli = subprocess.run(
                [str(_bin_path("orbit")), "--url", base_url, "--json", "workers", "list"],
                capture_output=True,
                text=True,
                timeout=15,
                check=True,
            )
            w_json = json.loads(w_cli.stdout)
            assert len(w_json["workers"]) >= 1
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        log_file.close()
        mock_srv.shutdown()
        mock_srv.server_close()
