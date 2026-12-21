"""End-to-end Python SDK + `orbit tools search` CLI test for Phase 3.3."""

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
    raise FileNotFoundError(
        f"{name} binary not found — run `cargo build --release --bin orbitd --bin orbit` first"
    )


AGENT_CODE = """
from orbit_sdk import BatchToolCall, MutatingToolNotAllowedInBatchError, TaskContext

def phase33_agent(ctx: TaskContext):
    # 1. Capability-filtered BM25 tool search
    search_ok = ctx.search_tools("read repo", max_results=5)
    search_names = [m.name for m in search_ok.matches]
    leak = ctx.search_tools("secret_admin_tool", max_results=5)

    # 2. Bounded concurrent ReadOnly batch
    batch_ok = ctx.tool_batch(
        [
            BatchToolCall(tool_name="read_repo", step_key=f"b_{i}", arguments={"item": i})
            for i in range(4)
        ],
        max_concurrency=4,
    )

    # 3. Mutating tool inside batch must fail closed with MutatingToolNotAllowedInBatchError
    mut_blocked = False
    try:
        ctx.tool_batch(
            [
                BatchToolCall(tool_name="read_repo", step_key="bm_0", arguments={"item": 0}),
                BatchToolCall(tool_name="write_repo", step_key="bm_1", arguments={"item": 1}),
            ]
        )
    except MutatingToolNotAllowedInBatchError:
        mut_blocked = True

    # 4. Reversible context compaction
    bulky = "AGENT_TRACE_ROW_" * 200
    comp = ctx.compact_context(
        [
            {"role": "system", "content": "System"},
            {"role": "tool", "tool_call_id": "c1", "content": bulky},
            {"role": "user", "content": "Next"},
            {"role": "assistant", "content": "Ok"},
        ],
        context_window_tokens=1000,
        preserve_recent_turns=2,
    )
    return {
        "search_names": search_names,
        "leak_count": len(leak.matches),
        "batch_succeeded": batch_ok.succeeded,
        "mut_blocked": mut_blocked,
        "comp_stage": comp.stage,
        "comp_digest": comp.offloads[0].digest if comp.offloads else None,
        "bulky_len": len(bulky),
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


def test_compaction_search_batch_and_analytics_e2e(tmp_path: Path) -> None:
    class ToolMockHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            return

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            req_json = json.loads(raw.decode("utf-8"))
            resp_body = json.dumps({"echo": req_json.get("item")}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp_body)))
            self.end_headers()
            self.wfile.write(resp_body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), ToolMockHandler)
    srv_thread = threading.Thread(target=server.serve_forever, daemon=True)
    srv_thread.start()

    mod_file = tmp_path / "p33_mod.py"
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
            # Register tools: read_repo (ReadOnly), write_repo (Mutating), secret_admin_tool
            for name, desc, endpoint, se in [
                (
                    "read_repo",
                    "Read repository files and metadata",
                    f"http://127.0.0.1:{server.server_port}/read",
                    "read_only",
                ),
                (
                    "write_repo",
                    "Write repository files",
                    f"http://127.0.0.1:{server.server_port}/write",
                    "mutating",
                ),
                (
                    "secret_admin_tool",
                    "Forbidden admin endpoint",
                    "https://forbidden.internal.local/admin",
                    "mutating",
                ),
            ]:
                resp = httpx.post(
                    f"{base_url}/v1/tools",
                    json={
                        "name": name,
                        "kind": "http",
                        "description": desc,
                        "input_schema": {
                            "type": "object",
                            "properties": {"item": {"type": "integer"}},
                        },
                        "trust_level": "trusted",
                        "side_effect_class": se,
                        "default_replay_policy": "replay",
                        "endpoint_url": endpoint,
                    },
                    timeout=5.0,
                )
                assert resp.status_code in (200, 201), resp.text

            exp = datetime.now(UTC) + timedelta(hours=1)
            cap = CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "net_egress", "host": "127.0.0.1", "wildcard": "deny"},
                expires_at=exp,
                revoked=False,
            )
            agent_id = uuid4()
            client.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="phase33-agent",
                runtime="python",
                entrypoint="p33_mod:phase33_agent",
                capability_ceiling=[cap],
            )
            wf = uuid4()
            submitted = client.submit_task(
                workflow_id=wf,
                agent_id=agent_id,
                agent_version="1.0.0",
                priority=TaskPriority.NORMAL,
                idempotency_key=f"p33-{uuid4()}",
                input_data={},
                requested_capabilities=[cap],
            )
            done = _wait_terminal(client, submitted.task_id)
            assert done.state == TaskState.COMPLETED
            out = done.output
            assert out is not None
            assert "read_repo" in out["search_names"]
            assert out["leak_count"] == 0
            assert out["batch_succeeded"] == 4
            assert out["mut_blocked"] is True
            assert out["comp_stage"] == "stage1_observation_masking"
            digest = out["comp_digest"]
            assert digest is not None

            # Verify reversible artifact slice
            slice_res = client.read_artifact_slice(digest, offset=0, limit=65536)
            assert len(slice_res.content) == out["bulky_len"]
            assert slice_res.content.startswith("AGENT_TRACE_ROW_")

            # Verify `orbit tools search --json` CLI
            cli_out = subprocess.check_output(
                [
                    str(_bin_path("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "tools",
                    "search",
                    "--task-id",
                    str(submitted.task_id),
                    "--epoch",
                    str(done.attempt_epoch),
                    "read repo",
                ],
                text=True,
            )
            cli_json = json.loads(cli_out)
            assert cli_json["matches"][0]["name"] == "read_repo"

            # Verify analytics reflects compaction and batch totals
            an_resp = httpx.get(f"{base_url}/v1/analytics/timeseries?range=24h", timeout=5.0)
            assert an_resp.status_code == 200
            totals = an_resp.json()["totals"]
            assert totals["compactions_triggered"] >= 1
            assert totals["compaction_tokens_saved"] > 0
            assert totals["tool_batches_executed"] >= 1
            assert totals["tool_batch_items_executed"] >= 4
    finally:
        orbitd_proc.terminate()
        try:
            orbitd_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            orbitd_proc.kill()
        server.shutdown()
        log_file.close()
