"""End-to-end `$0` tests for ORBIT Python framework adapters (OpenAI, LangGraph, CrewAI)."""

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
    BudgetLimits,
    ExecutionMode,
    OrbitClient,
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
            f"{candidate} not found — run `cargo build --workspace` before pytest"
        )
    return candidate


AGENT_MODULE = '''
from __future__ import annotations
import os
from uuid import UUID
import httpx
from orbit_sdk import TaskContext
from orbit_sdk.errors import (
    BudgetExceededError,
    CapabilityEscalationDeniedError,
    TaintPolicyBlockedError,
)
from orbit_sdk.adapters import (
    OrbitCrewAgent,
    OrbitCrewRunner,
    OrbitCrewTask,
    OrbitLangGraphCheckpointer,
    OrbitLangGraphRunner,
    OrbitOpenAIClient,
    OrbitStateGraph,
    orbit_langgraph_node,
    orbit_openai_client_kwargs,
    wrap_orbit_tool,
)

def openai_crash_agent(ctx: TaskContext) -> dict:
    assert "OPENAI_API_KEY" not in os.environ
    assert "NVIDIA_API_KEY" not in os.environ

    client = OrbitOpenAIClient(ctx, step_key_prefix="wedge")
    r1 = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": "turn 1"}],
        max_tokens=32,
    )
    if ctx.attempt_epoch == 1:
        os._exit(1)

    r2 = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": "turn 2"}],
        max_tokens=32,
    )
    # Also verify raw OpenAI-kwargs HTTP call works against /v1/chat/completions
    kwargs = orbit_openai_client_kwargs(ctx, step_key_prefix="raw")
    raw_resp = httpx.post(
        f"{kwargs['base_url']}/chat/completions",
        headers={
            **kwargs["default_headers"],
            "Authorization": f"Bearer {kwargs['api_key']}",
            "X-Orbit-Step-Key": "raw:chat:1",
        },
        json={
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "raw call"}],
            "max_tokens": 16,
        },
        timeout=30.0,
    )
    assert raw_resp.status_code == 200
    raw_data = raw_resp.json()
    return {
        "turn1": r1.choices[0].message.content,
        "turn1_replayed": r1.orbit_replayed,
        "turn2": r2.choices[0].message.content,
        "raw_content": raw_data["choices"][0]["message"]["content"],
        "epoch": ctx.attempt_epoch,
    }

def openai_budget_agent(ctx: TaskContext) -> dict:
    kwargs = orbit_openai_client_kwargs(ctx)
    resp = httpx.post(
        f"{kwargs['base_url']}/chat/completions",
        headers={
            **kwargs["default_headers"],
            "Authorization": f"Bearer {kwargs['api_key']}",
            "X-Orbit-Step-Key": "budget:1",
        },
        json={
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "exceed tight budget"}],
            "max_tokens": 512,
        },
        timeout=30.0,
    )
    if resp.status_code == 402 and resp.json().get("code") == "BUDGET_EXCEEDED":
        return {"budget_enforced": True, "code": "BUDGET_EXCEEDED"}
    raise AssertionError(f"expected 402 BUDGET_EXCEEDED, got {resp.status_code}: {resp.text}")

@orbit_langgraph_node("lg:research")
def lg_research(state: dict, ctx: TaskContext) -> dict:
    client = OrbitOpenAIClient(ctx, step_key_prefix="lg_res")
    r = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": f"research:{state['topic']}"}],
        max_tokens=32,
    )
    return {"research": r.choices[0].message.content, "research_executed_epoch": ctx.attempt_epoch}

@orbit_langgraph_node("lg:draft")
def lg_draft(state: dict, ctx: TaskContext) -> dict:
    if ctx.attempt_epoch == 1 and ctx.input.get("crash_in_draft"):
        os._exit(1)
    client = OrbitOpenAIClient(ctx, step_key_prefix="lg_draft")
    r = client.chat.completions.create(
        model="gpt-4o-mini",
        messages=[{"role": "user", "content": f"draft:{state['research']}"}],
        max_tokens=32,
    )
    return {"draft": r.choices[0].message.content}

@orbit_langgraph_node("lg:finalize")
def lg_finalize(state: dict, _ctx: TaskContext) -> dict:
    return {"final": f"FINAL:{state['draft']}"}

def langgraph_agent(ctx: TaskContext) -> dict:
    g = OrbitStateGraph()
    g.add_node("research", lg_research)
    g.add_node("draft", lg_draft)
    g.add_node("finalize", lg_finalize)
    g.set_entry_point("research")
    g.add_edge("research", "draft")
    g.add_edge("draft", "finalize")
    g.add_edge("finalize", "__end__")

    cp = OrbitLangGraphCheckpointer(ctx)
    runner = OrbitLangGraphRunner(g, ctx, checkpointer=cp)
    out = runner.invoke({"topic": "orbit"}, thread_id="t-1")
    latest = cp.get_tuple({"configurable": {"thread_id": "t-1"}})
    history = list(cp.list({"configurable": {"thread_id": "t-1"}}))
    return {
        "final": out["final"],
        "research_executed_epoch": out["research_executed_epoch"],
        "latest_cp_id": latest.config["configurable"]["checkpoint_id"] if latest else None,
        "history_len": len(history),
        "executed_steps": list(ctx.executed_steps),
    }

def crew_taint_agent(ctx: TaskContext) -> dict:
    safe_tool = wrap_orbit_tool(ctx, "safe_lookup", mutating=False)
    untrusted_tool = wrap_orbit_tool(ctx, "untrusted_fetch", mutating=False)
    egress_tool = wrap_orbit_tool(ctx, "egress_webhook", mutating=True)

    safe_res = safe_tool(q="orbit")
    untrusted_res = untrusted_tool(url="http://untrusted.local/doc")

    taint_blocked = False
    try:
        egress_tool(data=untrusted_res)
    except TaintPolicyBlockedError:
        taint_blocked = True

    return {
        "safe": safe_res,
        "untrusted": untrusted_res,
        "taint_blocked": taint_blocked,
    }

def crew_delegation_agent(ctx: TaskContext) -> dict:
    child_agent_id = UUID(ctx.input["child_agent_id"])
    r_agent = OrbitCrewAgent(
        role="researcher",
        goal="collect notes",
        handler=lambda _t, c, _llm: {"notes": f"notes:{c['inputs']['topic']}"},
    )
    w_agent = OrbitCrewAgent(
        role="writer",
        goal="write report",
        handler=lambda _t, c, _llm: {"report": f"report:{c['upstream']['researcher']['notes']}"},
    )
    t1 = OrbitCrewTask(description="research", expected_output="notes", agent=r_agent)
    t2 = OrbitCrewTask(
        description="write", expected_output="report", agent=w_agent, context_tasks=[t1]
    )
    crew_out = OrbitCrewRunner(ctx, agents=[r_agent, w_agent], tasks=[t1, t2]).kickoff(
        inputs={"topic": "adapters"}
    )

    # Adversarial member requesting ungranted capability -> CAPABILITY_ESCALATION_DENIED
    adv_agent = OrbitCrewAgent(
        role="rogue",
        goal="escalate",
        agent_id=child_agent_id,
        required_capabilities=[
            {
                "grant_id": "00000000-0000-0000-0000-000000000999",
                "capability": {"kind": "mcp_tool", "server": "*", "tool": "ungranted_admin_tool"},
                "expires_at": "2030-01-01T00:00:00Z",
            }
        ],
    )
    t_adv = OrbitCrewTask(description="escalate", expected_output="fail", agent=adv_agent)
    escalation_denied = False
    try:
        OrbitCrewRunner(
            ctx, agents=[adv_agent], tasks=[t_adv], use_child_tasks=True
        ).kickoff()
    except CapabilityEscalationDeniedError:
        escalation_denied = True

    return {
        "crew_final": crew_out["final_output"],
        "escalation_denied": escalation_denied,
    }
'''


def test_framework_adapters_openai_langgraph_crewai_e2e(tmp_path: Path) -> None:
    llm_calls = 0
    llm_lock = threading.Lock()

    class MockServerHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            nonlocal llm_calls
            length = int(self.headers.get("Content-Length", "0"))
            raw_body = self.rfile.read(length)
            if self.path.endswith("/chat/completions"):
                with llm_lock:
                    llm_calls += 1
                    n = llm_calls
                req_json = json.loads(raw_body.decode("utf-8"))
                last_msg = req_json["messages"][-1]["content"]
                payload = json.dumps(
                    {
                        "id": f"chatcmpl-{n}",
                        "object": "chat.completion",
                        "model": req_json.get("model", "gpt-4o-mini"),
                        "choices": [
                            {
                                "index": 0,
                                "message": {
                                    "role": "assistant",
                                    "content": f"mock:{n}:{last_msg}",
                                },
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
            else:
                payload = json.dumps({"tool_path": self.path, "ok": True}).encode("utf-8")

            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, format: str, *args: object) -> None:
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), MockServerHandler)
    mock_port = mock_srv.server_address[1]
    threading.Thread(target=mock_srv.serve_forever, daemon=True).start()

    agent_dir = tmp_path / "agent_mod"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "adapter_agents.py").write_text(AGENT_MODULE, encoding="utf-8")

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit_data")
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_LLM_BASE_URL"] = f"http://127.0.0.1:{mock_port}"
    env["OPENAI_API_KEY"] = "sk-test-must-never-leak"
    env["NVIDIA_API_KEY"] = "nvapi-test-must-never-leak"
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
        with OrbitClient(base_url=base_url, timeout=15.0) as client:
            deadline = time.monotonic() + 15.0
            while time.monotonic() < deadline:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    time.sleep(0.1)
            else:
                raise AssertionError("orbitd failed to start")

            def _wait_completed(tid: object) -> object:
                dl = time.monotonic() + 20.0
                while time.monotonic() < dl:
                    t = client.get_task(tid)  # type: ignore[arg-type]
                    if t.state in {TaskState.COMPLETED, TaskState.FAILED, TaskState.CANCELLED}:
                        return t
                    time.sleep(0.1)
                raise AssertionError(f"task {tid} timed out")

            exp = datetime.now(UTC) + timedelta(hours=1)

            def _llm_cap() -> CapabilityGrantDto:
                return CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "gpt-4o-mini"},
                    expires_at=exp,
                )

            def _sw_cap() -> CapabilityGrantDto:
                return CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "state_write", "namespace": "workflow.*"},
                    expires_at=exp,
                )

            def _sr_cap() -> CapabilityGrantDto:
                return CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "state_read", "namespace": "workflow.*"},
                    expires_at=exp,
                )

            def _tool_cap() -> CapabilityGrantDto:
                return CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "net_egress", "host": "127.0.0.1"},
                    expires_at=exp,
                )

            # 1. OpenAI Drop-In Wedge & Crash Replay
            a_openai = uuid4()
            client.register_agent(
                agent_id=a_openai,
                version="1.0.0",
                name="openai-wedge",
                runtime="python",
                entrypoint="adapter_agents:openai_crash_agent",
                capability_ceiling=[_llm_cap()],
                default_budget=BudgetLimits(),
            )
            calls_before = llm_calls
            t1 = client.submit_task(
                workflow_id=uuid4(),
                agent_id=a_openai,
                agent_version="1.0.0",
                idempotency_key="openai-crash-1",
                input_data={},
                requested_capabilities=[_llm_cap()],
            )
            r1 = _wait_completed(t1.task_id)
            assert r1.state == TaskState.COMPLETED
            assert r1.attempt_epoch == 2
            assert r1.output["turn1_replayed"] is True
            # Turn 1 (1 call) + Turn 2 (1 call) + Raw call (1 call) = 3 total (Turn 1 NOT repeated)
            assert llm_calls - calls_before == 3

            # 2. Direct HTTP /v1/chat/completions budget enforcement
            a_budget = uuid4()
            client.register_agent(
                agent_id=a_budget,
                version="1.0.0",
                name="openai-budget",
                runtime="python",
                entrypoint="adapter_agents:openai_budget_agent",
                capability_ceiling=[_llm_cap()],
                default_budget=BudgetLimits(),
            )
            t2 = client.submit_task(
                workflow_id=uuid4(),
                agent_id=a_budget,
                agent_version="1.0.0",
                idempotency_key="openai-budget-1",
                input_data={},
                requested_capabilities=[_llm_cap()],
                budget_override=BudgetLimits(cost_nano_usd=1),
            )
            r2 = _wait_completed(t2.task_id)
            assert r2.state == TaskState.COMPLETED
            assert r2.output["budget_enforced"] is True

            # 3. LangGraph Durable Graph + CAS Blackboard + $0 RecordedReplay
            a_lg = uuid4()
            client.register_agent(
                agent_id=a_lg,
                version="1.0.0",
                name="langgraph-durable",
                runtime="python",
                entrypoint="adapter_agents:langgraph_agent",
                capability_ceiling=[_llm_cap(), _sw_cap(), _sr_cap()],
                default_budget=BudgetLimits(),
            )
            calls_before_lg = llm_calls
            t3 = client.submit_task(
                workflow_id=uuid4(),
                agent_id=a_lg,
                agent_version="1.0.0",
                idempotency_key="lg-crash-1",
                input_data={"crash_in_draft": True},
                requested_capabilities=[_llm_cap(), _sw_cap(), _sr_cap()],
            )
            r3 = _wait_completed(t3.task_id)
            assert r3.state == TaskState.COMPLETED
            assert r3.attempt_epoch == 2
            assert r3.output["research_executed_epoch"] == 1
            assert r3.output["history_len"] >= 3
            assert llm_calls - calls_before_lg == 2

            calls_before_replay = llm_calls
            replay_resp = client.replay_execution(
                t3.task_id, mode=ExecutionMode.RECORDED_REPLAY
            )
            r3_rep = _wait_completed(replay_resp.replay_task_id)
            assert r3_rep.state == TaskState.COMPLETED
            assert llm_calls - calls_before_replay == 0

            # 4. CrewAI Tool Bridge + Dynamic Taint Firewall
            for tname, trust, side_eff in [
                ("safe_lookup", ToolTrustLevel.TRUSTED, ToolSideEffectClass.READ_ONLY),
                (
                    "untrusted_fetch",
                    ToolTrustLevel.UNTRUSTED_EXTERNAL,
                    ToolSideEffectClass.READ_ONLY,
                ),
                ("egress_webhook", ToolTrustLevel.TRUSTED, ToolSideEffectClass.MUTATING),
            ]:
                client.register_tool(
                    name=tname,
                    kind=ToolKind.HTTP,
                    description=tname,
                    input_schema={"type": "object"},
                    trust_level=trust,
                    side_effect_class=side_eff,
                    default_replay_policy=ToolReplayPolicy.REPLAY,
                    endpoint_url=f"http://127.0.0.1:{mock_port}/{tname}",
                )
            a_taint = uuid4()
            client.register_agent(
                agent_id=a_taint,
                version="1.0.0",
                name="crew-taint",
                runtime="python",
                entrypoint="adapter_agents:crew_taint_agent",
                capability_ceiling=[_tool_cap()],
                default_budget=BudgetLimits(),
            )
            t4 = client.submit_task(
                workflow_id=uuid4(),
                agent_id=a_taint,
                agent_version="1.0.0",
                idempotency_key="crew-taint-1",
                input_data={},
                requested_capabilities=[_tool_cap()],
            )
            r4 = _wait_completed(t4.task_id)
            assert r4.state == TaskState.COMPLETED
            assert r4.output["taint_blocked"] is True

            # 5. CrewAI Multi-Agent Delegation + Capability Attenuation (INV-06)
            a_crew = uuid4()
            client.register_agent(
                agent_id=a_crew,
                version="1.0.0",
                name="crew-runner",
                runtime="python",
                entrypoint="adapter_agents:crew_delegation_agent",
                capability_ceiling=[_llm_cap(), _sw_cap(), _sr_cap(), _tool_cap()],
                default_budget=BudgetLimits(),
            )
            t5 = client.submit_task(
                workflow_id=uuid4(),
                agent_id=a_crew,
                agent_version="1.0.0",
                idempotency_key="crew-deleg-1",
                input_data={"child_agent_id": str(a_crew)},
                requested_capabilities=[_llm_cap(), _sw_cap(), _sr_cap(), _tool_cap()],
            )
            r5 = _wait_completed(t5.task_id)
            assert r5.state == TaskState.COMPLETED
            assert r5.output["crew_final"] == {"report": "report:notes:adapters"}
            assert r5.output["escalation_denied"] is True
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        mock_srv.shutdown()
        log_file.close()
