"""Python SDK & CLI E2E tests for Phase 4 Step 4.1:
Model Catalog (`register_model`, `list_models`, `set_model_health`, `route_model`),
policy-driven `ctx.llm(..., routing_policy=..., cache_policy=...)`,
`orbit models list --json`, and `GET /v1/metrics` efficiency counters.
"""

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
    ModelCapability,
    ModelCostTier,
    ModelHealthStatus,
    OrbitClient,
    TaskState,
)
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
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --bin orbitd --bin orbit` before pytest"
        )
    return candidate


AGENT_MODULE = '''from __future__ import annotations
from typing import Any
from orbit_sdk import TaskContext

def router_cache_agent(ctx: TaskContext) -> dict[str, Any]:
    # 1. Automatic routing with LowestCost -> picks economy-fast
    r1 = ctx.llm(
        "step_auto",
        "auto",
        [{"role": "user", "content": "summarize"}],
        temperature=0.0,
        routing_policy={
            "mode": "automatic",
            "required_capabilities": ["structured_output"],
            "prefer": "lowest_cost",
        },
        cache_policy={
            "enabled": True,
            "ttl_seconds": 300,
            "context_digest": "py-ctx-1",
            "model_version": "v1",
        },
    )
    # 2. Exact identical repeat -> hits exact-key cache ($0, zero upstream call)
    r2 = ctx.llm(
        "step_cached",
        "auto",
        [{"role": "user", "content": "summarize"}],
        temperature=0.0,
        routing_policy={
            "mode": "automatic",
            "required_capabilities": ["structured_output"],
            "prefer": "lowest_cost",
        },
        cache_policy={
            "enabled": True,
            "ttl_seconds": 300,
            "context_digest": "py-ctx-1",
            "model_version": "v1",
        },
    )
    # 3. Coding capability -> routes to standard-coder
    r3 = ctx.llm(
        "step_code",
        "auto",
        [{"role": "user", "content": "write code"}],
        temperature=0.0,
        routing_policy={
            "mode": "automatic",
            "required_capabilities": ["coding"],
            "prefer": "lowest_cost",
        },
    )
    return {
        "m1": r1["model"],
        "m2": r2["model"],
        "m3": r3["model"],
    }
'''


def _wait_completed(client: OrbitClient, task_id, timeout_s: float = 20.0):  # noqa: ANN001, ANN202
    dl = time.monotonic() + timeout_s
    while True:
        dto = client.get_task(task_id)
        if dto.state == TaskState.COMPLETED:
            return dto
        if dto.state in (TaskState.FAILED, TaskState.CANCELLED):
            raise AssertionError(f"task {task_id} ended in {dto.state}: output={dto.output}")
        assert time.monotonic() < dl, f"timed out waiting for {task_id} (state={dto.state})"
        time.sleep(0.05)


def test_python_model_router_cache_and_cli_e2e(tmp_path: Path) -> None:
    upstream_calls = 0
    lock = threading.Lock()

    class MockHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            nonlocal upstream_calls
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            body = json.loads(raw)
            model = body.get("model", "unknown")
            with lock:
                upstream_calls += 1
            resp = json.dumps({
                "id": "chatcmpl-py-router",
                "model": model,
                "choices": [
                    {"index": 0, "message": {"role": "assistant", "content": f"ok:{model}"}}
                ],
                "usage": {"prompt_tokens": 50, "completion_tokens": 20},
            }).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp)))
            self.end_headers()
            self.wfile.write(resp)

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), MockHandler)
    mock_port = mock_srv.server_address[1]
    mock_thread = threading.Thread(target=mock_srv.serve_forever, daemon=True)
    mock_thread.start()

    agent_dir = tmp_path / "agents"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "rc_agents.py").write_text(AGENT_MODULE, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{mock_port}"
    existing_pp = env.get("PYTHONPATH", "")
    sdk_src = str(REPO_ROOT / "sdk" / "python" / "src")
    env["PYTHONPATH"] = (
        f"{agent_dir}{os.pathsep}{sdk_src}{os.pathsep}{existing_pp}"
        if existing_pp
        else f"{agent_dir}{os.pathsep}{sdk_src}"
    )

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        with OrbitClient(base_url=base_url) as client:
            deadline = time.monotonic() + 15.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    pass
                assert time.monotonic() < deadline, "orbitd failed to become healthy"
                time.sleep(0.1)

            client.register_model(
                model_id="economy-fast",
                provider="mock",
                display_name="Economy Fast",
                capabilities=[ModelCapability.FAST_CHEAP, ModelCapability.STRUCTURED_OUTPUT],
                context_window_tokens=16_000,
                cost_tier=ModelCostTier.ECONOMY,
                input_nano_usd_per_token=100,
                output_nano_usd_per_token=200,
                expected_latency_ms=80,
            )
            client.register_model(
                model_id="standard-coder",
                provider="mock",
                display_name="Standard Coder",
                capabilities=[ModelCapability.REASONING, ModelCapability.CODING],
                context_window_tokens=64_000,
                cost_tier=ModelCostTier.STANDARD,
                input_nano_usd_per_token=1_000,
                output_nano_usd_per_token=2_000,
                expected_latency_ms=200,
            )

            models = client.list_models()
            assert {m.model_id for m in models} == {"economy-fast", "standard-coder"}

            aid = uuid4()
            exp = datetime.now(UTC) + timedelta(hours=1)

            def _caps() -> list[CapabilityGrantDto]:
                return [
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "llm", "model": "economy-fast"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "llm", "model": "standard-coder"},
                        expires_at=exp,
                    ),
                ]

            client.register_agent(
                agent_id=aid,
                version="1.0.0",
                name="py-router-agent",
                runtime="python",
                entrypoint="rc_agents:router_cache_agent",
                capability_ceiling=_caps(),
            )
            task = client.submit_task(
                workflow_id=uuid4(),
                agent_id=aid,
                agent_version="1.0.0",
                idempotency_key="py-router-1",
                input_data={},
                requested_capabilities=_caps(),
            )
            done = _wait_completed(client, task.task_id)
            assert done.output == {
                "m1": "economy-fast",
                "m2": "economy-fast",
                "m3": "standard-coder",
            }
            # 3 ctx.llm calls, but step_cached hit cache -> only 2 upstream HTTP calls!
            assert upstream_calls == 2

            metrics = client.get_metrics()
            assert metrics.llm_cache_hits_total == 1
            assert metrics.cache_avoided_cost_nano_usd > 0

            # Verify CLI `orbit models list --json` and health update
            cli_list = subprocess.run(
                [str(_bin("orbit")), "--url", base_url, "--json", "models", "list"],
                check=True,
                capture_output=True,
                text=True,
            )
            listed = json.loads(cli_list.stdout)["models"]
            assert len(listed) == 2

            updated = client.set_model_health("economy-fast", ModelHealthStatus.DEGRADED)
            assert updated.health == ModelHealthStatus.DEGRADED
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        mock_srv.shutdown()
