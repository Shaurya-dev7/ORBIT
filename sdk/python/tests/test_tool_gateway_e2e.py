"""End-to-end Python SDK test for Tool & MCP Syscall Gateway, artifact slicing, CLI, and replay."""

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

from orbit_sdk import (
    ExecutionMode,
    OrbitClient,
    TaskPriority,
    TaskState,
    ToolKind,
    ToolReplayPolicy,
    ToolSideEffectClass,
    ToolTrustLevel,
)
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

def tool_agent(ctx: TaskContext):
    res = ctx.tool("fetch_big", "big_report", {"query": ctx.input["query"]})
    return {
        "paged": res["paged"],
        "artifact_ref": res["artifact_ref"],
        "replayed": res["replayed"],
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


def test_python_tool_gateway_paging_cli_and_zero_network_replay(tmp_path: Path) -> None:
    tool_calls = 0
    calls_lock = threading.Lock()
    big_text = "ORBIT_REPORT_" + ("Z" * 16_384)

    class MockToolHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            nonlocal tool_calls
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            with calls_lock:
                tool_calls += 1
            payload = json.dumps({"report": big_text}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, format: str, *args: object) -> None:
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), MockToolHandler)
    mock_port = mock_srv.server_address[1]
    threading.Thread(target=mock_srv.serve_forever, daemon=True).start()

    agent_dir = tmp_path / "agent_mod"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "tool_demo.py").write_text(AGENT_CODE, encoding="utf-8")

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit_data")
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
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

            tool = client.register_tool(
                name="big_report",
                kind=ToolKind.HTTP,
                description="Generates large report",
                input_schema={"type": "object", "required": ["query"]},
                trust_level=ToolTrustLevel.TRUSTED,
                side_effect_class=ToolSideEffectClass.READ_ONLY,
                default_replay_policy=ToolReplayPolicy.REPLAY,
                endpoint_url=f"http://127.0.0.1:{mock_port}/report",
            )
            assert tool.name == "big_report"
            assert any(t.name == "big_report" for t in client.list_tools().tools)

            # Verify `orbit tools list --json` CLI
            cli_proc = subprocess.run(
                [str(_bin_path("orbit")), "--url", base_url, "--json", "tools", "list"],
                capture_output=True,
                text=True,
                timeout=15,
                check=True,
            )
            cli_tools = json.loads(cli_proc.stdout)
            assert any(t["name"] == "big_report" for t in cli_tools["tools"])

            agent_id = uuid4()
            wf_id = uuid4()
            caps = [
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "net_egress", "host": "127.0.0.1"},
                    expires_at=datetime.now(UTC) + timedelta(hours=1),
                )
            ]
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="py-tool-agent",
                runtime="python",
                entrypoint="tool_demo:tool_agent",
                capability_ceiling=caps,
            )

            live = client.submit_task(
                workflow_id=wf_id,
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key=f"tool-live-{uuid4()}",
                input_data={"query": "q1"},
                priority=TaskPriority.NORMAL,
                requested_capabilities=caps,
            )
            live_done = _wait_terminal(client, live.task_id)
            assert live_done.state == TaskState.COMPLETED
            assert live_done.output["paged"] is True
            assert tool_calls == 1

            # Slice paged artifact via HTTP API
            digest = live_done.output["artifact_ref"].removeprefix("orbit://artifact/")
            sl = client.read_artifact_slice(digest, offset=0, limit=64)
            assert "ORBIT_REPORT_" in sl.content
            assert sl.total_bytes > 16_384

            # Zero-network recorded replay (0 new tool calls)
            rep = client.replay_execution(live.task_id, mode=ExecutionMode.RECORDED_REPLAY)
            rep_done = _wait_terminal(client, rep.replay_task_id)
            assert rep_done.state == TaskState.COMPLETED
            assert rep_done.output["replayed"] is True
            assert rep_done.output["artifact_ref"] == live_done.output["artifact_ref"]
            assert tool_calls == 1
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        mock_srv.shutdown()
        mock_srv.server_close()
