"""End-to-end Python SDK + `orbit providers list --json` test for live provider health."""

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

from orbit_sdk import OrbitClient, ProviderHealthDto, TaskPriority, TaskState
from orbit_sdk.models import CapabilityGrantDto

REPO_ROOT = Path(__file__).resolve().parents[3]


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _bin_path(name: str) -> Path:
    exe = f"{name}.exe" if sys.platform == "win32" else name
    for profile in ("release", "debug"):
        candidate = REPO_ROOT / "target" / profile / exe
        if candidate.exists():
            return candidate
    raise FileNotFoundError(
        f"{name} binary not found — run `cargo build --release --bin orbitd --bin orbit` first"
    )


AGENT_CODE = """
from orbit_sdk import TaskContext

def health_agent(ctx: TaskContext):
    r = ctx.llm("step_1", "health-model", [{"role": "user", "content": "ping"}], max_tokens=16)
    return {"reply": r["choices"][0]["message"]["content"]}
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


def test_provider_health_telemetry_sdk_and_cli_e2e(tmp_path: Path) -> None:
    call_count = 0
    lock = threading.Lock()

    class MockHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            return

        def do_POST(self) -> None:
            nonlocal call_count
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            with lock:
                call_count += 1
                idx = call_count
            if idx == 1:
                body = json.dumps(
                    {
                        "id": "chatcmpl-health-1",
                        "object": "chat.completion",
                        "model": "health-model",
                        "choices": [
                            {
                                "index": 0,
                                "message": {"role": "assistant", "content": "ok"},
                                "finish_reason": "stop",
                            }
                        ],
                        "usage": {
                            "prompt_tokens": 10,
                            "completion_tokens": 5,
                            "total_tokens": 15,
                        },
                    }
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return

            err_body = json.dumps({"error": {"message": "rate limit exceeded"}}).encode("utf-8")
            self.send_response(429)
            self.send_header("Content-Type", "application/json")
            self.send_header("Retry-After", "30")
            self.send_header("Content-Length", str(len(err_body)))
            self.end_headers()
            self.wfile.write(err_body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), MockHandler)
    srv_thread = threading.Thread(target=server.serve_forever, daemon=True)
    srv_thread.start()

    mod_file = tmp_path / "health_mod.py"
    mod_file.write_text(AGENT_CODE, encoding="utf-8")

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["PYTHONPATH"] = (
        f"{tmp_path}{os.pathsep}{REPO_ROOT / 'sdk' / 'python' / 'src'}"
        f"{os.pathsep}{env.get('PYTHONPATH', '')}"
    )

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    orbitd_proc = subprocess.Popen(
        [str(_bin_path("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )

    try:
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            try:
                r = httpx.get(f"{base_url}/v1/health", timeout=0.5)
                if r.status_code == 200:
                    break
            except Exception:
                time.sleep(0.1)
        else:
            raise RuntimeError("orbitd failed to become healthy")

        with OrbitClient(base_url, timeout=10.0) as client:
            # Register custom mock provider + model
            prov_resp = httpx.post(
                f"{base_url}/v1/providers",
                json={
                    "provider_id": "py-health-mock",
                    "display_name": "Python Health Mock",
                    "protocol": "open_ai_compatible",
                    "base_url": f"http://127.0.0.1:{server.server_port}/v1",
                    "auth_scheme": {"kind": "none"},
                    "enabled": True,
                },
                timeout=5.0,
            )
            assert prov_resp.status_code == 201, prov_resp.text

            model_resp = httpx.post(
                f"{base_url}/v1/models",
                json={
                    "model_id": "health-model",
                    "provider": "py-health-mock",
                    "display_name": "Health Model",
                    "capabilities": ["coding"],
                    "context_window_tokens": 32000,
                    "cost_tier": "standard",
                    "input_nano_usd_per_token": 10,
                    "output_nano_usd_per_token": 20,
                    "expected_latency_ms": 50,
                    "enabled": True,
                    "upstream_model_id": "health-model",
                },
                timeout=5.0,
            )
            assert model_resp.status_code == 201, model_resp.text

            exp = datetime.now(UTC) + timedelta(hours=1)
            cap = CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "llm", "model": "health-model", "wildcard": "deny"},
                expires_at=exp,
                revoked=False,
            )
            agent_id = uuid4()
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="health-agent",
                runtime="python",
                entrypoint="health_mod:health_agent",
                capability_ceiling=[cap],
            )

            # 1. Task 1 hits 200 OK
            wf1 = uuid4()
            t1 = client.submit_task(
                workflow_id=wf1,
                agent_id=agent_id,
                agent_version="1.0.0",
                priority=TaskPriority.NORMAL,
                idempotency_key=f"h1-{uuid4()}",
                input_data={},
                requested_capabilities=[cap],
            )
            res1 = _wait_terminal(client, t1.task_id)
            assert res1.state == TaskState.COMPLETED

            provs_ok = client.list_providers()
            target_ok = next(p for p in provs_ok if p.provider_id == "py-health-mock")
            assert isinstance(target_ok.health, ProviderHealthDto)
            assert target_ok.health.circuit_state == "closed"
            assert target_ok.health.ewma_latency_ms > 0.0
            assert target_ok.health.total_requests >= 1

            # 2. Task 2 hits 429 Retry-After: 30
            cap2 = CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "llm", "model": "health-model", "wildcard": "deny"},
                expires_at=exp,
                revoked=False,
            )
            t2 = client.submit_task(
                workflow_id=wf1,
                agent_id=agent_id,
                agent_version="1.0.0",
                priority=TaskPriority.NORMAL,
                idempotency_key=f"h2-{uuid4()}",
                input_data={},
                requested_capabilities=[cap2],
            )
            t2_done = _wait_terminal(client, t2.task_id)
            assert t2_done.state in (TaskState.FAILED, TaskState.COMPLETED)

            provs_open = client.list_providers()
            target_open = next(p for p in provs_open if p.provider_id == "py-health-mock")
            assert target_open.health is not None
            assert target_open.health.circuit_state == "open"
            assert target_open.health.cooldown_remaining_secs > 0
            assert target_open.health.total_rate_limits >= 1

            # 3. Verify `orbit providers list --json` exposes the same live health fields
            cli_out = subprocess.check_output(
                [str(_bin_path("orbit")), "--url", base_url, "--json", "providers", "list"],
                text=True,
            )
            cli_json = json.loads(cli_out)
            cli_item = next(
                p for p in cli_json["providers"] if p["provider_id"] == "py-health-mock"
            )
            assert cli_item["health"]["circuit_state"] == "open"
            assert cli_item["health"]["cooldown_remaining_secs"] > 0
            assert cli_item["health"]["total_rate_limits"] >= 1
    finally:
        orbitd_proc.terminate()
        try:
            orbitd_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            orbitd_proc.kill()
            orbitd_proc.wait(timeout=5)
        server.shutdown()
        server.server_close()
        log_file.close()
