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
    VerificationVerdict,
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


AGENTS_MODULE = '''from __future__ import annotations
from pathlib import Path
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

def slow_pin_agent(ctx: TaskContext) -> dict[str, Any]:
    import time
    from orbit_sdk import ConflictPolicy, StateScope

    wf_id = str(ctx.input["workflow_id"])
    for idx, val in enumerate(
        [
            {"summary": "hyd entry one alpha benchmark", "p95_ms": 42},
            {"summary": "hyd entry two alpha benchmark", "p95_ms": 88},
            {"summary": "hyd entry three alpha benchmark", "p95_ms": 120},
        ]
    ):
        ctx.state_write(
            StateScope.WORKFLOW,
            wf_id,
            f"hyd_{idx}",
            val,
            conflict_policy=ConflictPolicy.REJECT_STALE,
            summary=val["summary"],
            tags=["hyd-test"],
        )

    res = ctx.state_search(
        ctx.input["query"],
        scope_kind="workflow",
        scope_id=wf_id,
        tags=["hyd-test"],
        hydrate_top_k=2,
        max_hydrated_bytes=512,
    )
    gate_file = ctx.input.get("gate_file")
    if isinstance(gate_file, str) and gate_file:
        gate_dl = time.monotonic() + 10.0
        while not Path(gate_file).exists() and time.monotonic() < gate_dl:
            time.sleep(0.02)
    return {
        "hydrated_count": sum(1 for h in res.hits if h.hydrated_value is not None),
        "total_hits": res.total_hits,
    }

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

        # 5. 1-RTT hydration + persistent goal pinning + cross-family RetryWithFeedback
        client.register_model(
            model_id="provider-a:model-a",
            provider="provider-a",
            display_name="Producer Model A",
            capabilities=[ModelCapability.REASONING, ModelCapability.STRUCTURED_OUTPUT],
            context_window_tokens=128_000,
            cost_tier=ModelCostTier.STANDARD,
            input_nano_usd_per_token=100,
            output_nano_usd_per_token=100,
            expected_latency_ms=40,
            health=ModelHealthStatus.HEALTHY,
        )
        client.register_model(
            model_id="provider-b:model-b",
            provider="provider-b",
            display_name="Judge Model B",
            capabilities=[ModelCapability.REASONING, ModelCapability.STRUCTURED_OUTPUT],
            context_window_tokens=128_000,
            cost_tier=ModelCostTier.PREMIUM,
            input_nano_usd_per_token=100,
            output_nano_usd_per_token=100,
            expected_latency_ms=40,
            health=ModelHealthStatus.HEALTHY,
        )

        exp = datetime.now(UTC) + timedelta(hours=1)
        state_caps = [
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
        pin_agent = uuid4()
        client.register_agent(
            agent_id=pin_agent,
            version="1.0.0",
            name="py-pin-agent",
            runtime="python",
            entrypoint="py_ctx_agents:slow_pin_agent",
            capability_ceiling=state_caps,
        )

        # Cross-family verification with RetryWithFeedback
        ver_xf = client.run_verification(
            workflow_id=wf_id,
            task_id=t_wrt.task_id,
            target_output={"summary": "Claim without evidence"},
            policy={
                "checks": [
                    {
                        "kind": "llm_judge",
                        "routing_mode": {"mode": "fixed", "model_id": "provider-a:model-a"},
                        "rubric": "Verify claims",
                        "acceptance_criteria": ["Grounded"],
                        "min_score": 99,
                        "enforce_cross_family": True,
                        "producer_model_id": "provider-a:model-a",
                        "evidence_context_bundle_id": writer_out["bundle_id"],
                    }
                ],
                "on_failure": "retry_with_feedback",
                "max_remediations": 1,
            },
        )
        # Score=95 < min_score=99 triggers RetryTaskWithFeedback on provider-b:model-b.
        assert ver_xf.verification.verifier_model_id == "provider-b:model-b"
        assert ver_xf.verification.verdict == VerificationVerdict.RETRY_TASK_WITH_FEEDBACK
        assert ver_xf.feedback_directive is not None

        # Persistent steering + clear_steering_directive + ctx.state_search(hydrate_top_k=2)
        gate_file = tmp_path / "pin_gate.ok"
        t_pin = client.submit_task(
            agent_id=pin_agent,
            agent_version="1.0.0",
            workflow_id=wf_id,
            input_data={
                "query": "alpha benchmark",
                "workflow_id": str(wf_id),
                "gate_file": str(gate_file),
            },
            requested_capabilities=state_caps,
            idempotency_key=f"pin-{uuid4()}",
        )
        pinned = client.steer_task(
            t_pin.task_id, "Always cite verified IDs", persistent=True
        )
        assert pinned.persistent is True
        cleared = client.clear_steering_directive(t_pin.task_id, pinned.directive_id)
        assert cleared.cleared is True
        gate_file.write_text("go", encoding="utf-8")
        pin_deadline = time.monotonic() + 15.0
        while True:
            cur_pin = client.get_task(t_pin.task_id)
            if cur_pin.state == TaskState.COMPLETED:
                break
            if cur_pin.state in (TaskState.FAILED, TaskState.CANCELLED):
                raise RuntimeError(f"slow_pin_agent failed: {cur_pin}")
            if time.monotonic() > pin_deadline:
                raise RuntimeError(f"slow_pin_agent timed out in state {cur_pin.state}")
            time.sleep(0.1)
        pin_out = client.get_task(t_pin.task_id).output
        assert pin_out is not None
        assert pin_out["total_hits"] == 3
        assert pin_out["hydrated_count"] == 2

        hyd_res = client.search_state(
            "alpha benchmark",
            scope_kind="workflow",
            scope_id=str(wf_id),
            tags=["hyd-test"],
            limit=5,
            hydrate_top_k=2,
            max_hydrated_bytes=512,
        )
        assert hyd_res.total_hits == 3
        assert hyd_res.hits[0].hydrated_value is not None
        assert hyd_res.hits[1].hydrated_value is not None
        assert hyd_res.hits[2].hydrated_value is None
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


def test_python_inventory_grounding_and_atomic_claims_surgical_repair(tmp_path: Path) -> None:
    from orbit_sdk import ClaimEntailmentStatus, VerificationCheckSpec

    atomic_reply_1 = json.dumps(
        {
            "claims": [
                {
                    "claim_id": "c1",
                    "claim_text": "45/45 accuracy, 3.163s mean latency",
                    "span_quote": "45/45 accuracy, 3.163s mean latency",
                    "status": "supported",
                    "witness_source_id": "bench_summary",
                    "reason": "Matched",
                },
                {
                    "claim_id": "c2",
                    "claim_text": "OpenLux-Chat-7B achieved 112ms on single A100",
                    "span_quote": "OpenLux-Chat-7B achieved 112ms on single A100",
                    "status": "unsupported",
                    "witness_source_id": None,
                    "reason": "Not in bundle",
                },
            ]
        }
    )
    atomic_reply_2 = json.dumps(
        {
            "claims": [
                {
                    "claim_id": "c1",
                    "claim_text": "45/45 accuracy, 3.163s mean latency",
                    "span_quote": "45/45 accuracy, 3.163s mean latency",
                    "status": "supported",
                    "witness_source_id": "bench_summary",
                    "reason": "Matched",
                }
            ]
        }
    )
    replies = [atomic_reply_1, atomic_reply_2]

    class MockAtomicLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            content = replies.pop(0) if replies else atomic_reply_2
            resp_body = json.dumps(
                {
                    "id": "chatcmpl-py-atomic",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": content},
                        }
                    ],
                    "usage": {"prompt_tokens": 30, "completion_tokens": 20},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp_body)))
            self.end_headers()
            self.wfile.write(resp_body)

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    llm_server = ThreadingHTTPServer(("127.0.0.1", 0), MockAtomicLlmHandler)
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

        wf_id = uuid4()
        agent_id = uuid4()
        client.register_agent(
            agent_id=agent_id,
            version="1.0.0",
            name="atomic-py-agent",
            runtime="mock",
            entrypoint="mock:echo",
        )
        for mid, prov in [
            ("provider-a:model-a", "provider-a"),
            ("provider-b:model-b", "provider-b"),
        ]:
            client.register_model(
                model_id=mid,
                provider=prov,
                display_name=mid,
                capabilities=[ModelCapability.REASONING, ModelCapability.STRUCTURED_OUTPUT],
                context_window_tokens=128_000,
                cost_tier=ModelCostTier.STANDARD,
                input_nano_usd_per_token=100,
                output_nano_usd_per_token=100,
                expected_latency_ms=50,
                health=ModelHealthStatus.HEALTHY,
            )

        task = client.submit_task(
            agent_id=agent_id,
            agent_version="1.0.0",
            workflow_id=wf_id,
            input_data={},
            idempotency_key=f"atomic-{uuid4()}",
        )
        bundle = client.build_context(
            workflow_id=wf_id,
            target_task_id=task.task_id,
            target_model_id="provider-b:model-b",
        )
        bundle_id = bundle.bundle_id

        checks = [
            VerificationCheckSpec.inventory_grounding(["bench:summary-1"]),
            VerificationCheckSpec.atomic_claims(
                routing_mode={"mode": "fixed", "model_id": "provider-a:model-a"},
                evidence_context_bundle_id=bundle_id,
                producer_model_id="provider-a:model-a",
                enforce_cross_family=True,
            ),
        ]
        res1 = client.run_verification(
            workflow_id=wf_id,
            task_id=task.task_id,
            target_output={
                "text": (
                    "See [bench:summary-1]: 45/45 accuracy, 3.163s mean latency. "
                    "OpenLux-Chat-7B achieved 112ms on single A100."
                )
            },
            policy={
                "checks": [
                c.model_dump(mode="json", by_alias=True, exclude_none=True)
                for c in checks
            ],
                "on_failure": "retry_with_feedback",
                "max_remediations": 2,
            },
        )
        assert res1.verification.verdict == VerificationVerdict.RETRY_TASK_WITH_FEEDBACK
        assert res1.verification.verifier_model_id == "provider-b:model-b"
        assert res1.surgical_repair is not None
        assert res1.surgical_repair.preserve_claims == ["45/45 accuracy, 3.163s mean latency"]
        assert len(res1.surgical_repair.repair_claims) == 1
        assert res1.surgical_repair.repair_claims[0].status == ClaimEntailmentStatus.UNSUPPORTED

        res2 = client.run_verification(
            workflow_id=wf_id,
            task_id=task.task_id,
            target_output={
                "text": "See [bench:summary-1]: 45/45 accuracy, 3.163s mean latency."
            },
            policy={
                "checks": [
                c.model_dump(mode="json", by_alias=True, exclude_none=True)
                for c in checks
            ],
                "on_failure": "retry_with_feedback",
                "max_remediations": 2,
            },
        )
        assert res2.verification.verdict == VerificationVerdict.PASSED
        assert res2.surgical_repair is None

        # P0.2 strict_cross_family & Tier-1 zero-LLM deterministic catch from Python SDK
        t1_check = VerificationCheckSpec.atomic_claims(
            routing_mode={"mode": "fixed", "model_id": "provider-a:model-a"},
            evidence_context_bundle_id=bundle_id,
            producer_model_id="provider-a:model-a",
            enforce_cross_family=True,
            strict_cross_family=True,
            strict_numeric_grounding=True,
        )
        assert t1_check.strict_cross_family is True
        assert t1_check.strict_numeric_grounding is True

        res_t1 = client.run_verification(
            workflow_id=wf_id,
            task_id=task.task_id,
            target_output={
                "claims": [
                    {
                        "claim_id": "c_fake",
                        "claim_text": "Pass rate was 48.42%.",
                        "witness_source_id": "[SRC-99]",
                        "span_quote": "48.42% pass rate",
                    }
                ]
            },
            policy={
                "checks": [t1_check.model_dump(mode="json", by_alias=True, exclude_none=True)],
                "on_failure": "fail",
                "max_remediations": 0,
            },
        )
        assert res_t1.verification.verdict == VerificationVerdict.FAILED
        assert res_t1.verification.verifier_model_id is None
        assert res_t1.cascade_summary is not None
        assert res_t1.cascade_summary.tier1_rejected == 1
        assert "unknown witness_source_id" in res_t1.verification.outcomes[0]["claims"][0]["reason"]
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
