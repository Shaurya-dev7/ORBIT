"""Option B E2E: /v1/responses, /v1/embeddings, and verified swarm auto-steer."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from uuid import uuid4

from orbit_sdk import OrbitClient, TaskState
from orbit_sdk.models import BudgetLimits, CapabilityGrantDto


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _orbitd_bin() -> Path:
    repo = Path(__file__).resolve().parents[3]
    exe = ".exe" if os.name == "nt" else ""
    rel = repo / "target" / "release" / f"orbitd{exe}"
    if rel.exists():
        return rel
    return repo / "target" / "debug" / f"orbitd{exe}"


class _MockUpstream(BaseHTTPRequestHandler):
    chat_hits = 0
    embed_hits = 0

    def do_POST(self) -> None:  # noqa: N802
        ln = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(ln)
        if self.path.endswith("/embeddings"):
            _MockUpstream.embed_hits += 1
            body = json.dumps(
                {
                    "object": "list",
                    "model": "text-embedding-3-small",
                    "data": [{"object": "embedding", "index": 0, "embedding": [0.25, 0.75]}],
                    "usage": {"prompt_tokens": 5, "total_tokens": 5},
                }
            ).encode()
        else:
            _MockUpstream.chat_hits += 1
            body = json.dumps(
                {
                    "id": "chatcmpl-py-optb",
                    "model": "gpt-4o-mini",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": "Python Option B OK"},
                            "finish_reason": "stop",
                        }
                    ],
                    "usage": {"prompt_tokens": 9, "completion_tokens": 4, "total_tokens": 13},
                }
            ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        return


def test_python_sdk_responses_embeddings_and_swarm_auto_steer() -> None:
    _MockUpstream.chat_hits = 0
    _MockUpstream.embed_hits = 0
    up_srv = ThreadingHTTPServer(("127.0.0.1", 0), _MockUpstream)
    up_port = up_srv.server_address[1]
    Thread(target=up_srv.serve_forever, daemon=True).start()

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    with tempfile.TemporaryDirectory() as tmp:
        env = os.environ.copy()
        env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
        env["ORBIT_DATA_DIR"] = tmp
        env["ORBIT_PYTHON_BIN"] = sys.executable
        env["ORBIT_LLM_BASE_URL"] = f"http://127.0.0.1:{up_port}/v1"
        env["OPENAI_API_KEY"] = "sk-py-optb-mock"
        proc = subprocess.Popen(
            [str(_orbitd_bin()), "--auth-mode", "local"],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            with OrbitClient(base_url=base_url, timeout=15.0) as client:
                dl = time.monotonic() + 15.0
                while time.monotonic() < dl:
                    try:
                        if client.health().status == "ok":
                            break
                    except Exception:
                        time.sleep(0.1)

                aid = uuid4()
                wf_id = uuid4()
                exp = datetime.now(UTC) + timedelta(hours=1)
                caps = [
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "llm", "model": "*", "wildcard": "allow_explicit"},
                        expires_at=exp,
                    )
                ]
                client.register_agent(
                    agent_id=aid,
                    version="1.0.0",
                    name="py-optb-agent",
                    runtime="mock",
                    entrypoint="mock:run",
                    capability_ceiling=caps,
                    default_budget=BudgetLimits(),
                )
                t_a = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=aid,
                    agent_version="1.0.0",
                    idempotency_key=f"py-a-{wf_id}",
                    input_data={"behavior": "sleep_then_succeed", "sleep_ms": 5000},
                    requested_capabilities=caps,
                )
                t_b = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=aid,
                    agent_version="1.0.0",
                    idempotency_key=f"py-b-{wf_id}",
                    input_data={"behavior": "sleep_then_succeed", "sleep_ms": 5000},
                    requested_capabilities=[
                        CapabilityGrantDto(
                            grant_id=uuid4(),
                            capability={"kind": "llm", "model": "*", "wildcard": "allow_explicit"},
                            expires_at=exp,
                        )
                    ],
                    auto_steer_topics=["swarm.updates"],
                )
                dl = time.monotonic() + 15.0
                for tid in (t_a.task_id, t_b.task_id):
                    while client.get_task(tid).state != TaskState.RUNNING:
                        assert time.monotonic() < dl, f"task {tid} did not enter RUNNING"
                        time.sleep(0.05)

                resp = client.responses_create(
                    t_a.task_id,
                    1,
                    model="gpt-4o-mini",
                    input_data="Ping",
                    instructions="Be short",
                    step_key="py-resp-1",
                )
                assert resp["object"] == "response"
                assert resp["output_text"] == "Python Option B OK"

                emb = client.create_embeddings(
                    t_a.task_id,
                    1,
                    model="text-embedding-3-small",
                    input_data="ORBIT vector",
                    step_key="py-emb-1",
                )
                assert emb["object"] == "list"
                assert len(emb["data"][0]["embedding"]) == 2

                pub = client._client.post(
                    "/v1/topics/publish",
                    headers={
                        "x-orbit-task-id": str(t_a.task_id),
                        "x-orbit-attempt-epoch": "1",
                    },
                    json={
                        "topic": "swarm.updates",
                        "message_type": "insight",
                        "payload": {"msg": "use 30B-A3B"},
                    },
                )
                pub.raise_for_status()
                assert pub.json()["auto_steered_tasks"] == 1
                b_directives = client.list_steering(t_b.task_id)
                assert len(b_directives.directives) == 1
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            up_srv.shutdown()
            up_srv.server_close()
