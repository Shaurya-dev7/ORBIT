"""End-to-end tests for zero-network recorded replay, hybrid fork, and `orbit replay` CLI."""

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

from orbit_sdk import ExecutionMode, OrbitClient, TaskPriority, TaskState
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

def two_step_agent(ctx: TaskContext):
    mode = ctx.input.get("test_mode", "normal")
    s1 = ctx.step(
        "prep",
        lambda: {"prepared": ctx.input.get("topic", "orbit")},
        request_payload={"topic": ctx.input.get("topic", "orbit")},
    )
    prompt1 = "MUTATED_PROMPT_1" if mode == "diverge_llm" else "summarize step 1"
    r1 = ctx.llm("step_1", "gpt-4o-mini", [{"role": "user", "content": prompt1}], max_tokens=32)
    if mode == "missing_step":
        ctx.step("unrecorded_extra_step", lambda: {"should": "never_run"})
    r2 = ctx.llm(
        "step_2",
        "gpt-4o-mini",
        [{"role": "user", "content": "summarize step 2"}],
        max_tokens=32,
    )
    return {
        "prep": s1,
        "r1": r1["choices"][0]["message"]["content"],
        "r2": r2["choices"][0]["message"]["content"],
    }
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


def test_python_recorded_replay_hybrid_fork_and_cli(tmp_path: Path) -> None:
    upstream_calls = 0
    calls_lock = threading.Lock()

    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            nonlocal upstream_calls
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            req = json.loads(raw.decode("utf-8"))
            with calls_lock:
                upstream_calls += 1
                n = upstream_calls
            prompt = req["messages"][-1]["content"]
            payload = json.dumps(
                {
                    "id": f"chatcmpl-py-{n}",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": f"mock#{n}:{prompt}"},
                        }
                    ],
                    "usage": {"prompt_tokens": 20, "completion_tokens": 10},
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
    mock_thread = threading.Thread(target=mock_srv.serve_forever, daemon=True)
    mock_thread.start()

    agent_dir = tmp_path / "agent_mod"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "replay_demo.py").write_text(AGENT_CODE, encoding="utf-8")

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{mock_port}"
    env["ORBIT_LLM_API_KEY"] = "sk-replay-secret"
    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join([p for p in (str(agent_dir), sdk_dir, existing_pp) if p])

    log_path = tmp_path / "orbitd.log"
    log_file = log_path.open("w+", encoding="utf-8")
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
            expires = datetime.now(UTC) + timedelta(hours=1)
            caps = [
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "gpt-4o-mini"},
                    expires_at=expires,
                )
            ]
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="py-replay-agent",
                runtime="python",
                entrypoint="replay_demo:two_step_agent",
                capability_ceiling=caps,
            )

            # 1. Run original live execution (2 upstream LLM calls)
            live_task = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key=f"live-{uuid4()}",
                input_data={"topic": "orbit", "test_mode": "normal"},
                priority=TaskPriority.NORMAL,
                requested_capabilities=caps,
            )
            live_done = _wait_terminal(client, live_task.task_id)
            assert live_done.state == TaskState.COMPLETED
            assert upstream_calls == 2

            # 2. Recorded replay via SDK (0 new upstream LLM calls)
            rep = client.replay_execution(
                live_task.task_id, mode=ExecutionMode.RECORDED_REPLAY
            )
            rep_done = _wait_terminal(client, rep.replay_task_id)
            assert rep_done.state == TaskState.COMPLETED
            assert rep_done.output == live_done.output
            assert upstream_calls == 2

            rep_events = client.get_events(rep.replay_task_id).events
            assert len(rep_events) > 0
            assert all(ev.execution_mode == ExecutionMode.RECORDED_REPLAY for ev in rep_events)

            # 3. Recorded replay via `orbit replay` CLI
            cli_proc = subprocess.run(
                [
                    str(_bin_path("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "replay",
                    str(live_task.task_id),
                    "--mode",
                    "recorded",
                    "--wait",
                ],
                capture_output=True,
                text=True,
                timeout=20,
                check=True,
            )
            cli_json = json.loads(cli_proc.stdout)
            assert cli_json["state"] == "completed"
            assert cli_json["output"] == live_done.output
            assert upstream_calls == 2

            # 4. Missing recording fails closed with 0 upstream calls
            missing_rep = client.replay_execution(
                live_task.task_id,
                mode=ExecutionMode.RECORDED_REPLAY,
                input_override={"topic": "orbit", "test_mode": "missing_step"},
            )
            missing_done = _wait_terminal(client, missing_rep.replay_task_id)
            assert missing_done.state == TaskState.FAILED
            assert upstream_calls == 2

            # 5. Divergence detection fails closed with 0 upstream calls
            div_rep = client.replay_execution(
                live_task.task_id,
                mode=ExecutionMode.RECORDED_REPLAY,
                input_override={"topic": "orbit", "test_mode": "diverge_llm"},
            )
            div_done = _wait_terminal(client, div_rep.replay_task_id)
            assert div_done.state == TaskState.FAILED
            assert upstream_calls == 2

            # 6. Hybrid fork after step_1: replays prep + step_1, runs step_2 live (+1 call)
            fork_rep = client.replay_execution(
                live_task.task_id,
                mode=ExecutionMode.HYBRID_FORK,
                fork_after_step="step_1",
            )
            fork_done = _wait_terminal(client, fork_rep.replay_task_id)
            assert fork_done.state == TaskState.COMPLETED
            assert upstream_calls == 3
            assert fork_done.output["r1"] == live_done.output["r1"]
            assert fork_done.output["r2"].startswith("mock#3:")
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        mock_srv.shutdown()
        mock_srv.server_close()
