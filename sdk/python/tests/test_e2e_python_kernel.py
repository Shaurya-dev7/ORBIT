"""End-to-end test spawning the real `orbitd` Rust kernel and executing a Python OS worker."""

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


def _orbitd_bin() -> Path:
    name = "orbitd.exe" if sys.platform == "win32" else "orbitd"
    candidate = REPO_ROOT / "target" / "debug" / name
    if not candidate.exists():
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --workspace` before pytest"
        )
    return candidate


def test_real_orbitd_python_worker_crash_recovery_e2e(tmp_path: Path) -> None:
    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["RUST_LOG"] = "debug"
    # Deliberately set a secret in parent env; demo_agent asserts it is scrubbed from worker
    env["OPENAI_API_KEY"] = "sk-test-must-never-leak-to-python-worker"

    demo_dir = str(REPO_ROOT / "examples" / "python_crash_recovery")
    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join([p for p in (demo_dir, sdk_dir, existing_pp) if p])

    log_path = tmp_path / "orbitd.log"
    log_file = log_path.open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_orbitd_bin())],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )

    try:
        with OrbitClient(base_url=base_url, timeout=10.0) as client:
            # 1. Wait for /v1/health
            deadline = time.monotonic() + 10.0
            while True:
                try:
                    health = client.health()
                    assert health.status == "ok"
                    assert health.wal_enabled is True
                    break
                except Exception:
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(0.05)

            # 2. Register real Python agent
            agent_id = uuid4()
            agent = client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="python-crash-demo",
                runtime="python",
                entrypoint="demo_agent:run",
            )
            assert agent.agent_id == agent_id

            # 3. Idempotent task submission
            wf_id = uuid4()
            idem_key = f"py-e2e-{uuid4()}"
            t1 = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key=idem_key,
                priority=TaskPriority.HIGH,
                input_data={"simulate_crash_on_epoch_1": True},
            )
            t2 = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key=idem_key,
                priority=TaskPriority.HIGH,
                input_data={"simulate_crash_on_epoch_1": True},
            )
            assert t1.task_id == t2.task_id

            # 4. Wait for epoch=1 crash -> kernel recovery -> epoch=2 completion
            task_deadline = time.monotonic() + 15.0
            final_task = t1
            while time.monotonic() < task_deadline:
                final_task = client.get_task(t1.task_id)
                if final_task.state == TaskState.COMPLETED:
                    break
                assert final_task.state != TaskState.FAILED, (
                    f"task failed unexpectedly: {final_task}"
                )
                time.sleep(0.05)

            assert final_task.state == TaskState.COMPLETED
            assert final_task.attempt_epoch == 2
            assert final_task.output is not None
            # Step 1 ran on epoch 1 and was replayed from checkpoint on epoch 2
            assert final_task.output["data"]["fetched_at_epoch"] == 1
            assert final_task.output["summary"] == {"count": 3, "sum": 6}
            assert final_task.output["attempt_epoch"] == 2
            assert final_task.output["executed_steps_this_attempt"] == ["summarize"]

            # 5. Verify gapless causal event timeline
            events_resp = client.get_events(t1.task_id)
            assert len(events_resp.events) >= 5
            seq_ids = [e.seq_id for e in events_resp.events]
            assert seq_ids == sorted(seq_ids)
            assert len(set(seq_ids)) == len(seq_ids)
    except Exception:
        proc.terminate()
        proc.wait(timeout=5)
        log_file.flush()
        print("\n=== orbitd.log ===\n" + log_path.read_text(encoding="utf-8"))
        raise
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        log_file.close()


def test_python_zero_cost_recorded_llm_crash_recovery_e2e(tmp_path: Path) -> None:
    upstream_calls = 0

    class MockHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            nonlocal upstream_calls
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            upstream_calls += 1
            body = json.dumps(
                {
                    "id": "chatcmpl-py-replay",
                    "choices": [
                        {
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "content": "ORBIT recorded LLM response",
                            },
                        }
                    ],
                    "usage": {"prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), MockHandler)
    mock_port = server.server_address[1]
    srv_thread = threading.Thread(target=server.serve_forever, daemon=True)
    srv_thread.start()

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_llm_data"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{mock_port}"
    env["ORBIT_LLM_API_KEY"] = "sk-vault-secret-999999"
    env["OPENAI_API_KEY"] = "sk-test-must-never-leak-to-python-worker"

    demo_dir = str(REPO_ROOT / "examples" / "python_crash_recovery")
    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join([p for p in (demo_dir, sdk_dir, existing_pp) if p])

    log_path = tmp_path / "orbitd_llm.log"
    log_file = log_path.open("w+", encoding="utf-8")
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
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(0.05)

            agent_id = uuid4()
            grant = CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "llm", "model": "gpt-4o-mini"},
                expires_at=datetime.now(UTC) + timedelta(hours=1),
            )
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="python-llm-replay",
                runtime="python",
                entrypoint="demo_agent:run_llm_replay",
                capability_ceiling=[grant],
            )

            task = client.submit_task(
                workflow_id=uuid4(),
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key=f"py-llm-{uuid4()}",
                input_data={"simulate_crash_on_epoch_1": True},
                requested_capabilities=[grant],
            )

            task_deadline = time.monotonic() + 15.0
            final_task = task
            while time.monotonic() < task_deadline:
                final_task = client.get_task(task.task_id)
                if final_task.state == TaskState.COMPLETED:
                    break
                assert final_task.state != TaskState.FAILED, f"task failed: {final_task}"
                time.sleep(0.05)

            assert final_task.state == TaskState.COMPLETED
            assert final_task.attempt_epoch == 2
            assert final_task.output == {
                "llm_content": "ORBIT recorded LLM response",
                "attempt_epoch": 2,
            }
            # Critical proof: upstream mock LLM received EXACTLY 1 call across both epochs!
            assert upstream_calls == 1
    finally:
        server.shutdown()
        server.server_close()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        log_file.close()
