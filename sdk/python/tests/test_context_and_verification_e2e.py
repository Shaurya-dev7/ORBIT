"""Python SDK & CLI E2E tests for Phase 4 Step 4.3:
2-model Python workflow (Research Agent -> Writer Agent using `ctx.build_context(...)`)
-> `client.run_verification(...)` (deterministic + LlmJudge via `LlmGateway`),
plus `orbit context list --workflow-id ... --json`
and `orbit verifications list --workflow-id ... --json`.
"""

from __future__ import annotations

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
    OrbitClient,
    TaskState,
    VerificationVerdict,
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


AGENTS_MODULE = '''from __future__ import annotations
from typing import Any
from orbit_sdk import TaskContext

def research_agent(ctx: TaskContext) -> dict[str, Any]:
    return ctx.step(
        "research",
        lambda: {
            "summary": "ORBIT separates untrusted planning from Rust kernel authority.",
            "large_notes": "N" * 4096,
            "messages": [{"role": "user", "content": "raw multi-turn transcript to strip"}],
        },
    )

def writer_agent(ctx: TaskContext) -> dict[str, Any]:
    upstream_id = ctx.input["upstream_task_id"]
    bundle = ctx.build_context(
        upstream_task_ids=[upstream_id],
        target_model_id="writer-std",
        budget_config={"max_inline_bytes": 1024, "max_upstream_summary_bytes": 512},
    )
    return {
        "bundle_id": bundle["bundle_id"],
        "context_digest": bundle["context_digest"],
        "omitted_bytes": bundle["omitted_raw_history_bytes"],
        "summary": "ORBIT kernel summary verified",
        "confidence": 0.94,
    }
'''


def test_python_context_builder_and_verification_cli_e2e(tmp_path: Path) -> None:
    judge_reply = json.dumps(
        {
            "passed": True,
            "score": 95,
            "reason": "Accurate cross-model summary",
        }
    )

    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            resp_body = json.dumps(
                {
                    "id": "chatcmpl-py-ver",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": judge_reply},
                        }
                    ],
                    "usage": {"prompt_tokens": 22, "completion_tokens": 12},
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
    llm_thread = threading.Thread(target=llm_server.serve_forever, daemon=True)
    llm_thread.start()

    (tmp_path / "py_ctx_agents.py").write_text(AGENTS_MODULE, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "orbit-data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{llm_port}"
    env["ORBIT_PYTHON_BIN"] = sys.executable
    sdk_src = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = os.pathsep.join(
        [str(tmp_path), sdk_src] + ([existing_pp] if existing_pp else [])
    )

    log_file = (tmp_path / "orbitd.log").open("wb")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        client = OrbitClient(base_url, timeout=10.0)
        deadline = time.monotonic() + 15.0
        while True:
            try:
                if client.health().status == "ok":
                    break
            except Exception:
                pass
            if time.monotonic() > deadline:
                raise RuntimeError("orbitd did not become healthy")
            time.sleep(0.1)

        res_id = uuid4()
        wrt_id = uuid4()
        wf_id = uuid4()

        client.register_agent(
            agent_id=res_id,
            version="1.0.0",
            name="py-researcher",
            runtime="python",
            entrypoint="py_ctx_agents:research_agent",
        )
        client.register_agent(
            agent_id=wrt_id,
            version="1.0.0",
            name="py-writer",
            runtime="python",
            entrypoint="py_ctx_agents:writer_agent",
        )
        client.register_model(
            model_id="judge-std",
            provider="mock",
            display_name="Judge Std",
            capabilities=[ModelCapability.REASONING, ModelCapability.STRUCTURED_OUTPUT],
            context_window_tokens=128_000,
            cost_tier=ModelCostTier.STANDARD,
            input_nano_usd_per_token=100,
            output_nano_usd_per_token=100,
            expected_latency_ms=50,
            health=ModelHealthStatus.HEALTHY,
        )

        # 1. Run Research Agent
        t_res = client.submit_task(
            agent_id=res_id,
            agent_version="1.0.0",
            workflow_id=wf_id,
            input_data={},
            idempotency_key=f"res-{uuid4()}",
        )
        res_deadline = time.monotonic() + 15.0
        while client.get_task(t_res.task_id).state != TaskState.COMPLETED:
            if time.monotonic() > res_deadline:
                raise RuntimeError("research task timed out")
            time.sleep(0.1)

        # 2. Run Writer Agent which calls `ctx.build_context(upstream_task_ids=[...])`
        t_wrt = client.submit_task(
            agent_id=wrt_id,
            agent_version="1.0.0",
            workflow_id=wf_id,
            input_data={"upstream_task_id": str(t_res.task_id)},
            idempotency_key=f"wrt-{uuid4()}",
        )
        wrt_deadline = time.monotonic() + 15.0
        while True:
            t_state = client.get_task(t_wrt.task_id)
            if t_state.state == TaskState.COMPLETED:
                break
            if time.monotonic() > wrt_deadline:
                raise RuntimeError(f"writer task timed out; state={t_state.state}")
            time.sleep(0.1)

        writer_out = t_state.output
        assert writer_out is not None
        assert writer_out["omitted_bytes"] > 4096
        assert len(writer_out["context_digest"]) == 64

        # 3. Run Verification Engine (deterministic + LlmJudge)
        ver_resp = client.run_verification(
            workflow_id=wf_id,
            task_id=t_wrt.task_id,
            target_output=writer_out,
            policy={
                "checks": [
                    {
                        "kind": "json_schema",
                        "schema": {
                            "type": "object",
                            "required": ["summary", "confidence"],
                        },
                    },
                    {
                        "kind": "numeric_range",
                        "json_pointer": "/confidence",
                        "min": 0.5,
                        "max": 1.0,
                    },
                    {
                        "kind": "llm_judge",
                        "routing_mode": {"mode": "fixed", "model_id": "judge-std"},
                        "rubric": "Check summary quality",
                        "acceptance_criteria": ["Mentions ORBIT"],
                        "min_score": 80,
                    },
                ],
                "on_failure": "fail",
                "max_remediations": 1,
            },
        )
        assert ver_resp.verification.verdict == VerificationVerdict.PASSED

        # 4. Verify CLI `orbit context list` and `orbit verifications list`
        ctx_out = subprocess.check_output(
            [
                str(_bin("orbit")),
                "--url",
                base_url,
                "--json",
                "context",
                "list",
                "--workflow-id",
                str(wf_id),
            ],
            text=True,
        )
        ctx_json = json.loads(ctx_out)
        assert len(ctx_json["bundles"]) == 1
        assert ctx_json["bundles"][0]["omitted_raw_history_bytes"] > 4096

        ver_out = subprocess.check_output(
            [
                str(_bin("orbit")),
                "--url",
                base_url,
                "--json",
                "verifications",
                "list",
                "--workflow-id",
                str(wf_id),
            ],
            text=True,
        )
        ver_json = json.loads(ver_out)
        assert len(ver_json["verifications"]) == 1
        assert ver_json["verifications"][0]["verdict"] == "passed"
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        llm_server.shutdown()
