"""Python SDK streaming E2E test (`OrbitOpenAIClient.chat.completions.create(..., stream=True)`)."""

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

from orbit_sdk import ExecutionMode, OrbitClient, TaskState
from orbit_sdk.models import CapabilityGrantDto

REPO_ROOT = Path(__file__).resolve().parents[3]


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _bin(name: str) -> Path:
    exe = f"{name}.exe" if sys.platform == "win32" else name
    candidate = REPO_ROOT / "target" / "debug" / exe
    if not candidate.exists():
        raise FileNotFoundError(f"{candidate} not found")
    return candidate


AGENT_MODULE = '''from __future__ import annotations
from typing import Any
from orbit_sdk import TaskContext
from orbit_sdk.adapters import OrbitOpenAIClient


def stream_worker(ctx: TaskContext) -> dict[str, Any]:
    client = OrbitOpenAIClient(ctx, step_key_prefix="py-stream")
    chunks = list(
        client.chat.completions.create(
            model="gpt-4o-mini",
            messages=[{"role": "user", "content": "stream test"}],
            stream=True,
            step_key="stream-step-1",
        )
    )
    text = "".join((c.choices[0].delta.content or "") for c in chunks if c.choices)
    replayed = any(c.orbit_replayed for c in chunks)
    client.close()
    return {"text": text, "chunk_count": len(chunks), "replayed": replayed}
'''


def test_python_openai_adapter_streaming_and_replay(tmp_path: Path) -> None:
    (tmp_path / "py_stream_agent.py").write_text(AGENT_MODULE, encoding="utf-8")

    upstream_hits = 0

    class _MockSseHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            nonlocal upstream_hits
            length = int(self.headers.get("content-length", "0"))
            _ = self.rfile.read(length)
            upstream_hits += 1
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            frames = [
                {
                    "id": "chatcmpl-py-1",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": "gpt-4o-mini",
                    "choices": [
                        {
                            "index": 0,
                            "delta": {"role": "assistant", "content": "Py "},
                            "finish_reason": None,
                        }
                    ],
                },
                {
                    "id": "chatcmpl-py-1",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": "gpt-4o-mini",
                    "choices": [
                        {
                            "index": 0,
                            "delta": {"content": "Streams!"},
                            "finish_reason": None,
                        }
                    ],
                },
                {
                    "id": "chatcmpl-py-1",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": "gpt-4o-mini",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7},
                },
            ]
            for f in frames:
                self.wfile.write(f"data: {json.dumps(f)}\n\n".encode())
                self.wfile.flush()
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()

        def log_message(self, format: str, *args: object) -> None:
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), _MockSseHandler)
    mock_port = mock_srv.server_address[1]
    mock_thread = threading.Thread(target=mock_srv.serve_forever, daemon=True)
    mock_thread.start()

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit_data")
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_LLM_BASE_URL"] = f"http://127.0.0.1:{mock_port}/v1"
    env["OPENAI_API_KEY"] = "sk-test-local"
    sdk_src = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join(
        [str(tmp_path), sdk_src] + ([existing_pp] if existing_pp else [])
    )

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        with OrbitClient(base_url=base_url, timeout=15.0) as client:
            deadline = time.monotonic() + 10.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    pass
                assert time.monotonic() < deadline, "orbitd failed to start"
                time.sleep(0.05)

            exp = datetime.now(UTC) + timedelta(hours=1)
            caps = [
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "*", "wildcard": "allow_explicit"},
                    expires_at=exp,
                ),
            ]
            aid = uuid4()
            client.register_agent(
                agent_id=aid,
                version="1.0.0",
                name="py-stream-agent",
                runtime="python",
                entrypoint="py_stream_agent:stream_worker",
                capability_ceiling=caps,
            )

            wf_id = uuid4()
            t = client.submit_task(
                workflow_id=wf_id,
                agent_id=aid,
                agent_version="1.0.0",
                idempotency_key="py-stream-1",
                input_data={},
                requested_capabilities=caps,
            )
            dl = time.monotonic() + 15.0
            final = None
            while time.monotonic() < dl:
                cur = client.get_task(t.task_id)
                if cur.state in (TaskState.COMPLETED, TaskState.FAILED):
                    final = cur
                    break
                time.sleep(0.1)
            assert final is not None and final.state == TaskState.COMPLETED, f"failed: {final}"
            assert final.output["text"] == "Py Streams!"
            assert final.output["chunk_count"] >= 2
            assert upstream_hits == 1

            # Replay at $0 (0 upstream hits)
            rep = client.replay_execution(t.task_id, mode=ExecutionMode.RECORDED_REPLAY)
            dl2 = time.monotonic() + 15.0
            final_rep = None
            while time.monotonic() < dl2:
                cur = client.get_task(rep.replay_task_id)
                if cur.state in (TaskState.COMPLETED, TaskState.FAILED):
                    final_rep = cur
                    break
                time.sleep(0.1)
            assert final_rep is not None and final_rep.state == TaskState.COMPLETED
            assert final_rep.output["text"] == "Py Streams!"
            assert final_rep.output["replayed"] is True
            assert upstream_hits == 1
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5.0)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        mock_srv.shutdown()
