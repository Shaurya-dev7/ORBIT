"""Phase P0.1 E2E `$0` tests for zero-rewrite Python DX:
- `OrbitApp` + `@app.agent` / `@app.step` durable crash-resume memoization
- `OrbitLangGraphSaver` round-trip checkpoint save/load/list + persistence on live `orbitd`
- `OrbitOpenAIAgentsRunner` / `wrap_openai_client` routing through `orbit-gateway`
"""

from __future__ import annotations

import asyncio
import json
import os
import socket
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

from orbit_sdk import (
    ModelCapability,
    ModelCostTier,
    ModelHealthStatus,
    OrbitApp,
    OrbitClient,
    OrbitLangGraphSaver,
    wrap_openai_client,
)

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


def _wait_healthy(client: OrbitClient, timeout_s: float = 15.0) -> None:
    dl = time.monotonic() + timeout_s
    while True:
        try:
            if client.health().status == "ok":
                return
        except Exception:
            pass
        assert time.monotonic() < dl, "orbitd failed to become healthy"
        time.sleep(0.1)


def test_p01_decorators_langgraph_saver_and_openai_wrapper_e2e(tmp_path: Path) -> None:
    captured_llm_requests: list[tuple[dict[str, str], dict[str, object]]] = []

    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            if self.path == "/dispatch":
                self.send_response(202)
                self.send_header("Content-Type", "application/json")
                ack = b'{"accepted":true}'
                self.send_header("Content-Length", str(len(ack)))
                self.end_headers()
                self.wfile.write(ack)
                return
            body = json.loads(raw.decode("utf-8"))
            captured_llm_requests.append((dict(self.headers), body))
            resp_body = json.dumps(
                {
                    "id": "chatcmpl-p01",
                    "model": "p01-mock",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": "orbit-routed-ok"},
                        }
                    ],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 6},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp_body)))
            self.end_headers()
            self.wfile.write(resp_body)

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    llm_server = ThreadingHTTPServer(("127.0.0.1", 0), MockLlmHandler)
    llm_port = llm_server.server_address[1]
    threading.Thread(target=llm_server.serve_forever, daemon=True).start()

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit-data")
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{llm_port}"
    log_file = (tmp_path / "orbitd.log").open("wb")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        app = OrbitApp(base_url=base_url)
        client = app.client
        _wait_healthy(client)

        def _wait_dispatched(task_id) -> int:  # noqa: ANN001
            dl = time.monotonic() + 10.0
            while time.monotonic() < dl:
                dto = client.get_task(task_id)
                if dto.attempt_epoch >= 1:
                    return int(dto.attempt_epoch)
                time.sleep(0.05)
            raise AssertionError(f"task {task_id} was not dispatched in time")

        # 1. @app.agent + @app.step durable crash-resume proof ($0 replay of step 1)
        step1_calls = 0
        step2_calls = 0
        crash_once = True

        @app.step(name="fetch_doc")
        async def fetch_doc(doc_id: str) -> dict[str, object]:
            nonlocal step1_calls
            step1_calls += 1
            return {"doc_id": doc_id, "text": "durable content"}

        @app.step(name="summarize_doc")
        async def summarize_doc(doc: dict[str, object]) -> dict[str, object]:
            nonlocal step2_calls
            step2_calls += 1
            return {"summary": f"sum:{doc['doc_id']}"}

        # Pre-register durable http_push agent so orbitd dispatches it to Running (epoch=1)
        wf_id = uuid4()
        res_agent_id = app._ensure_agent_registered(
            name="research_agent",
            runtime="http_push",
            entrypoint=f"http://127.0.0.1:{llm_port}/dispatch",
            daily_budget_usd=1.0,
        )
        from datetime import UTC, datetime, timedelta

        from orbit_sdk.models import CapabilityGrantDto

        exp = datetime.now(UTC) + timedelta(hours=24)
        res_caps = [
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "state_read", "namespace": "workflow.*"},
                expires_at=exp,
            ),
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "state_write", "namespace": "workflow.*"},
                expires_at=exp,
            ),
        ]
        res_task = client.submit_task(
            workflow_id=wf_id,
            agent_id=res_agent_id,
            agent_version="1.0.0",
            idempotency_key="p01-res-1",
            input_data={"topic": "doc-42"},
            requested_capabilities=res_caps,
        )
        _wait_dispatched(res_task.task_id)

        @app.agent(name="research_agent", agent_id=res_agent_id, daily_budget_usd=1.0)
        async def research_agent(topic: str) -> dict[str, object]:
            doc = await fetch_doc(topic)
            if crash_once:
                raise RuntimeError("simulated crash before step 2")
            return await summarize_doc(doc)

        try:
            asyncio.run(
                research_agent(
                    "doc-42",
                    workflow_id=wf_id,
                    idempotency_key="p01-res-1",
                    task_id=res_task.task_id,
                )
            )
            raise AssertionError("expected simulated crash")
        except RuntimeError:
            pass
        assert step1_calls == 1
        assert step2_calls == 0

        # Resume with same workflow_id & idempotency_key: step 1 MUST replay from ORBIT checkpoint
        crash_once = False
        result = asyncio.run(
            research_agent(
                "doc-42",
                workflow_id=wf_id,
                idempotency_key="p01-res-1",
                task_id=res_task.task_id,
            )
        )
        assert result == {"summary": "sum:doc-42"}
        assert step1_calls == 1, f"expected step1 memoized (1 call), got {step1_calls}"
        assert step2_calls == 1

        # 2. OrbitLangGraphSaver round-trip save/load/list + put_writes on live orbitd
        lg_wf = uuid4()
        lg_agent = uuid4()
        lg_caps = [
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "state_read", "namespace": "workflow.*"},
                expires_at=exp,
            ),
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "state_write", "namespace": "workflow.*"},
                expires_at=exp,
            ),
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "llm", "model": "p01-mock"},
                expires_at=exp,
            ),
        ]
        client.register_agent(
            agent_id=lg_agent,
            version="1.0.0",
            name="lg-saver-agent",
            runtime="http_push",
            entrypoint=f"http://127.0.0.1:{llm_port}/dispatch",
            capability_ceiling=lg_caps,
        )
        lg_task = client.submit_task(
            workflow_id=lg_wf,
            agent_id=lg_agent,
            agent_version="1.0.0",
            idempotency_key=f"lg-{uuid4()}",
            input_data={},
            requested_capabilities=lg_caps,
        )
        lg_epoch = _wait_dispatched(lg_task.task_id)
        saver = OrbitLangGraphSaver(
            client, scope_id=lg_wf, task_id=lg_task.task_id, attempt_epoch=lg_epoch
        )
        cfg = {"configurable": {"thread_id": "thread-p01"}}
        saved_cfg = saver.put(cfg, {"id": "cp-1", "channel_values": {"count": 7}}, {"step": 1})
        saver.put_writes(saved_cfg, [("count", 8)], task_id="node-a")
        tup = saver.get_tuple(saved_cfg)
        assert tup is not None
        assert tup.checkpoint["channel_values"]["count"] == 7
        assert tup.pending_writes == [("node-a", "count", 8)]
        listed = list(saver.list(cfg, limit=5))
        assert len(listed) == 1
        assert listed[0].checkpoint["id"] == "cp-1"

        # 3. wrap_openai_client routes chat calls through orbit-gateway & memoizes replays
        client.register_model(
            model_id="p01-mock",
            provider="openai",
            display_name="P01 Mock",
            capabilities=[ModelCapability.REASONING],
            context_window_tokens=16_000,
            cost_tier=ModelCostTier.ECONOMY,
            input_nano_usd_per_token=10,
            output_nano_usd_per_token=10,
            expected_latency_ms=20,
            health=ModelHealthStatus.HEALTHY,
        )
        wrapped = wrap_openai_client(
            object(),
            client,
            workflow_id=lg_wf,
            task_id=lg_task.task_id,
            attempt_epoch=lg_epoch,
            step_key_prefix="wrap-p01",
            extra_headers={"X-Orbit-Test": "p01"},
        )
        out1 = wrapped.chat.completions.create(
            model="p01-mock",
            messages=[{"role": "user", "content": "ping"}],
            step_key="wrap-p01:1",
        )
        out2 = wrapped.chat.completions.create(
            model="p01-mock",
            messages=[{"role": "user", "content": "ping"}],
            step_key="wrap-p01:1",
        )
        assert out1["choices"][0]["message"]["content"] == "orbit-routed-ok"
        assert out2["choices"][0]["message"]["content"] == "orbit-routed-ok"
        assert len(captured_llm_requests) == 1, "second call with same step_key must memoize"
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        log_file.close()
        llm_server.shutdown()
        llm_server.server_close()
