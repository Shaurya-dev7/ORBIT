"""End-to-end Python SDK test for serverless `http_push` worker dispatch & callbacks."""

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

from orbit_sdk import (
    OrbitClient,
    TaskPriority,
    TaskState,
    verify_orbit_webhook_signature,
)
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
    raise FileNotFoundError(f"{name} binary not found")


def test_python_http_push_webhook_signature_and_async_callback(tmp_path: Path) -> None:
    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    worker_secret = "py-u41-http-push-secret"
    received: dict[str, dict] = {}
    sig_ok: list[bool] = []

    class ServerlessHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            return

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            raw_body = self.rfile.read(length)
            sig = self.headers.get("X-Orbit-Signature", "")
            sig_ok.append(verify_orbit_webhook_signature(worker_secret, raw_body, sig))
            body = json.loads(raw_body.decode("utf-8"))
            received[body["task_id"]] = body

            payload = json.dumps({"accepted": True}).encode("utf-8")
            self.send_response(202)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    srv = ThreadingHTTPServer(("127.0.0.1", 0), ServerlessHandler)
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit_data")
    env["ORBIT_ALLOW_LOCAL_HTTP_PUSH"] = "1"
    env["ORBIT_WORKER_AUTH_TOKEN"] = worker_secret
    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_bin_path("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )

    try:
        deadline = time.time() + 15.0
        while time.time() < deadline:
            try:
                r = httpx.get(f"{base_url}/v1/health", timeout=1.0)
                if r.status_code == 200:
                    break
            except Exception:
                pass
            time.sleep(0.1)
        else:
            raise RuntimeError("orbitd failed to start")

        hook_url = f"http://127.0.0.1:{srv.server_address[1]}/run"
        with OrbitClient(base_url=base_url) as client:
            grant = CapabilityGrantDto(
                grant_id=uuid4(),
                capability={
                    "kind": "fs_read",
                    "path_prefix": "/workspace",
                    "wildcard_policy": "deny",
                },
                expires_at=datetime.now(UTC) + timedelta(hours=1),
            )
            agent = client.register_agent(
                agent_id=uuid4(),
                name="py-http-push-agent",
                version="1.0.0",
                runtime="http_push",
                entrypoint=hook_url,
                capability_ceiling=[grant],
            )
            wf_id = uuid4()
            task = client.submit_task(
                agent_id=agent.agent_id,
                agent_version="1.0.0",
                workflow_id=wf_id,
                priority=TaskPriority.NORMAL,
                idempotency_key=f"py-hp-{uuid4()}",
                input_data={"hello": "serverless"},
                requested_capabilities=[grant],
            )

            # Wait for orbitd to push signed payload to our serverless mock
            push_deadline = time.time() + 10.0
            while str(task.task_id) not in received and time.time() < push_deadline:
                time.sleep(0.05)
            assert str(task.task_id) in received
            assert sig_ok == [True]
            pushed = received[str(task.task_id)]
            assert pushed["task_token"]

            # Complete via worker_complete callback
            done = client.worker_complete(
                task.task_id,
                pushed["attempt_epoch"],
                {"from": "python-serverless", "echo": pushed["input"]["hello"]},
                task_token=pushed["task_token"],
            )
            assert done.state == TaskState.COMPLETED
            assert done.output == {"from": "python-serverless", "echo": "serverless"}
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        srv.shutdown()
        srv.server_close()
        log_file.close()
