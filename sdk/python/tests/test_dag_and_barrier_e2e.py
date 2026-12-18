"""Python SDK & CLI E2E tests for Acyclic DAGs, Dynamic Child Spawning,
Quorum Barriers (`2 of 3` deadlock-free slot release), Privilege Escalation, and Taint Propagation.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from datetime import UTC, datetime, timedelta
from pathlib import Path
from uuid import UUID, uuid4

from orbit_sdk import (
    DagFailurePolicy,
    DagNodeSpec,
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


def _bin(name: str) -> Path:
    exe = f"{name}.exe" if sys.platform == "win32" else name
    candidate = REPO_ROOT / "target" / "debug" / exe
    if not candidate.exists():
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --bin orbitd --bin orbit` before pytest"
        )
    return candidate


AGENT_MODULE = '''from __future__ import annotations
import time
from typing import Any
from uuid import UUID, uuid4
from datetime import UTC, datetime, timedelta
from orbit_sdk import (
    CapabilityEscalationDeniedError,
    TaintPolicyBlockedError,
    TaskContext,
)
from orbit_sdk.models import CapabilityGrantDto

def dag_root(ctx: TaskContext) -> dict[str, Any]:
    return {"base": ctx.input["x"] * 2}

def dag_branch(ctx: TaskContext) -> dict[str, Any]:
    base = ctx.dependency_outputs["a"]["base"]
    time.sleep(float(ctx.input.get("sleep_s", 0.0)))
    return {"branch": ctx.input["name"], "val": base + ctx.input["add"]}

def dag_join(ctx: TaskContext) -> dict[str, Any]:
    b_val = ctx.dependency_outputs["b"]["val"]
    c_val = ctx.dependency_outputs["c"]["val"]
    return {"sum": b_val + c_val, "deps": sorted(ctx.dependency_outputs.keys())}

def fanout_child(ctx: TaskContext) -> dict[str, Any]:
    delay = float(ctx.input.get("sleep_s", 0.0))
    if delay > 0:
        time.sleep(delay)
    if ctx.input.get("should_fail"):
        raise RuntimeError("planned straggler failure")
    return {"child_idx": ctx.input["idx"], "parent": str(ctx.input["tag"])}

def fanout_parent(ctx: TaskContext) -> dict[str, Any]:
    child_agent = UUID(ctx.input["child_agent_id"])
    children = []
    for i in range(3):
        sleep_s = 1.8 if i == 2 else 0.03
        cid = ctx.spawn_child(
            f"child_{i}",
            agent_id=child_agent,
            input_data={"idx": i, "sleep_s": sleep_s, "tag": ctx.input["tag"]},
        )
        children.append(cid)

    barrier_res = ctx.wait_barrier("quorum_2", children, quorum=2)
    return {
        "tag": ctx.input["tag"],
        "children_count": len(children),
        "completed_count": len(barrier_res.get("completed_ids", [])),
        "status": barrier_res.get("status"),
    }

def taint_child(ctx: TaskContext) -> dict[str, Any]:
    try:
        ctx.tool("egress_post", "ext-mutator", {"payload": "secret"})
        return {"blocked": False}
    except TaintPolicyBlockedError as exc:
        return {"blocked": True, "code": exc.code}

def security_parent(ctx: TaskContext) -> dict[str, Any]:
    child_agent = UUID(ctx.input["child_agent_id"])
    exp = datetime.now(UTC) + timedelta(minutes=30)

    # 1. Privilege escalation attempt (parent holds mock-small, requests mock-large)
    escalated_rejected = False
    try:
        ctx.spawn_child(
            "esc_attempt",
            agent_id=child_agent,
            input_data={},
            capabilities=[
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "mock-large"},
                    expires_at=exp,
                )
            ],
        )
    except CapabilityEscalationDeniedError as exc:
        escalated_rejected = exc.code == "CAPABILITY_ESCALATION_DENIED"

    # 2. Read UntrustedExternal tool -> taints parent
    _ = ctx.tool("read_ext", "ext-reader", {"path": "/note.txt"})

    # 3. Spawn attenuated child carrying net.egress -> inherits taint automatically -> blocked!
    child_id = ctx.spawn_child(
        "tainted_child",
        agent_id=child_agent,
        input_data={},
        capabilities=[
            CapabilityGrantDto(
                grant_id=uuid4(),
                capability={"kind": "net_egress", "host": "127.0.0.1"},
                expires_at=exp,
            )
        ],
    )
    res = ctx.wait_barrier("wait_child", [child_id], quorum=1)
    child_out = list(res.get("completed", {}).values())[0]
    return {
        "escalation_rejected": escalated_rejected,
        "child_blocked": child_out["blocked"],
        "child_code": child_out["code"],
    }
'''


def test_python_diamond_dag_quorum_barrier_security_and_cli(tmp_path: Path) -> None:
    mod_file = tmp_path / "dag_agents.py"
    mod_file.write_text(AGENT_MODULE, encoding="utf-8")

    ext_dir = tmp_path / "ext_root"
    ext_dir.mkdir()
    (ext_dir / "note.txt").write_text("untrusted external content", encoding="utf-8")

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_WARM_POOL"] = "1"
    env["ORBIT_WARM_MAX_CONCURRENT"] = "8"

    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    parts = [str(tmp_path), sdk_dir]
    if existing_pp:
        parts.append(existing_pp)
    env["PYTHONPATH"] = os.pathsep.join(parts)

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_bin("orbitd"))],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )

    try:
        with OrbitClient(base_url=base_url, timeout=15.0) as client:
            dl = time.monotonic() + 10.0
            while True:
                try:
                    if client.health().status == "ok":
                        break
                except Exception:
                    pass
                assert time.monotonic() < dl
                time.sleep(0.05)

            exp = datetime.now(UTC) + timedelta(hours=1)
            ceil_caps = [
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "mock-small"},
                    expires_at=exp,
                ),
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "llm", "model": "mock-large"},
                    expires_at=exp,
                ),
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "fs_read", "path_prefix": "/*"},
                    expires_at=exp,
                ),
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "net_egress", "host": "127.0.0.1"},
                    expires_at=exp,
                ),
            ]

            def reg(name: str, ep: str) -> UUID:
                aid = uuid4()
                client.register_agent(
                    agent_id=aid,
                    version="1.0.0",
                    name=name,
                    runtime="python",
                    entrypoint=ep,
                    capability_ceiling=ceil_caps,
                )
                return aid

            root_aid = reg("dag-root", "dag_agents:dag_root")
            branch_aid = reg("dag-branch", "dag_agents:dag_branch")
            join_aid = reg("dag-join", "dag_agents:dag_join")
            fchild_aid = reg("fanout-child", "dag_agents:fanout_child")
            fparent_aid = reg("fanout-parent", "dag_agents:fanout_parent")
            tchild_aid = reg("taint-child", "dag_agents:taint_child")
            secparent_aid = reg("sec-parent", "dag_agents:security_parent")

            # 1. Diamond DAG A -> [B, C] -> D + CLI `orbit workflows show`
            dag_wf = uuid4()
            dag_res = client.submit_dag(
                workflow_id=dag_wf,
                failure_policy=DagFailurePolicy.FAIL_FAST,
                nodes=[
                    DagNodeSpec(
                        node_key="a",
                        agent_id=root_aid,
                        agent_version="1.0.0",
                        input={"x": 5},
                    ),
                    DagNodeSpec(
                        node_key="b",
                        agent_id=branch_aid,
                        agent_version="1.0.0",
                        depends_on=["a"],
                        input={"name": "b", "add": 3, "sleep_s": 0.02},
                    ),
                    DagNodeSpec(
                        node_key="c",
                        agent_id=branch_aid,
                        agent_version="1.0.0",
                        depends_on=["a"],
                        input={"name": "c", "add": 7, "sleep_s": 0.05},
                    ),
                    DagNodeSpec(
                        node_key="d",
                        agent_id=join_aid,
                        agent_version="1.0.0",
                        depends_on=["b", "c"],
                        input={},
                    ),
                ],
            )
            d_tid = dag_res.task_ids_by_node["d"]
            dl = time.monotonic() + 20.0
            while True:
                d_task = client.get_task(d_tid)
                assert d_task.state != TaskState.FAILED
                if d_task.state == TaskState.COMPLETED:
                    break
                assert time.monotonic() < dl
                time.sleep(0.05)

            assert d_task.output == {"sum": 30, "deps": ["b", "c"]}

            cli_wf = subprocess.run(
                [str(_bin("orbit")), "--url", base_url, "--json", "workflows", "show", str(dag_wf)],
                capture_output=True,
                text=True,
                check=True,
                timeout=10,
            )
            wf_json = json.loads(cli_wf.stdout)
            assert len(wf_json["tasks"]) == 4
            assert len(wf_json["dependencies"]) == 4

            # 2. Deadlock-Free Quorum Barrier
            # (max_global_concurrency=2, 2 concurrent parents x 3 children each, quorum=2)
            fan_wf = uuid4()
            p1 = client.submit_task(
                workflow_id=fan_wf,
                agent_id=fparent_aid,
                agent_version="1.0.0",
                idempotency_key="fanout-p1",
                input_data={"child_agent_id": str(fchild_aid), "tag": "p1"},
            )
            p2 = client.submit_task(
                workflow_id=fan_wf,
                agent_id=fparent_aid,
                agent_version="1.0.0",
                idempotency_key="fanout-p2",
                input_data={"child_agent_id": str(fchild_aid), "tag": "p2"},
            )

            dl = time.monotonic() + 20.0
            while True:
                s1 = client.get_task(p1.task_id)
                s2 = client.get_task(p2.task_id)
                assert s1.state != TaskState.FAILED and s2.state != TaskState.FAILED
                if s1.state == TaskState.COMPLETED and s2.state == TaskState.COMPLETED:
                    break
                assert time.monotonic() < dl, (
                    f"quorum barrier timed out: s1={s1.state}, s2={s2.state}"
                )
                time.sleep(0.05)

            assert s1.output is not None and s2.output is not None
            assert s1.output["status"] == "satisfied"
            assert s2.output["status"] == "satisfied"
            assert s1.output["completed_count"] >= 2
            assert s2.output["completed_count"] >= 2

            # Verify no duplicate children spawned upon parent resumption
            fan_summary = client.get_workflow(fan_wf)
            p1_children = [t for t in fan_summary.tasks if t.parent_task_id == p1.task_id]
            p2_children = [t for t in fan_summary.tasks if t.parent_task_id == p2.task_id]
            assert len(p1_children) == 3
            assert len(p2_children) == 3

            # 3. Child privilege escalation & taint propagation defense
            client.register_tool(
                name="ext-reader",
                kind=ToolKind.FILESYSTEM,
                input_schema={"type": "object"},
                trust_level=ToolTrustLevel.UNTRUSTED_EXTERNAL,
                side_effect_class=ToolSideEffectClass.READ_ONLY,
                default_replay_policy=ToolReplayPolicy.REPLAY,
                root_dir=str(ext_dir),
            )
            client.register_tool(
                name="ext-mutator",
                kind=ToolKind.HTTP,
                input_schema={"type": "object"},
                trust_level=ToolTrustLevel.TRUSTED,
                side_effect_class=ToolSideEffectClass.MUTATING,
                default_replay_policy=ToolReplayPolicy.BLOCK,
                endpoint_url="http://127.0.0.1:9/never",
            )

            sec_wf = uuid4()
            sec_task = client.submit_task(
                workflow_id=sec_wf,
                agent_id=secparent_aid,
                agent_version="1.0.0",
                idempotency_key="sec-parent-1",
                input_data={"child_agent_id": str(tchild_aid)},
                requested_capabilities=[
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "llm", "model": "mock-small"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "fs_read", "path_prefix": "/*"},
                        expires_at=exp,
                    ),
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "net_egress", "host": "127.0.0.1"},
                        expires_at=exp,
                    ),
                ],
            )
            dl = time.monotonic() + 20.0
            while True:
                st = client.get_task(sec_task.task_id)
                assert st.state != TaskState.FAILED, f"security parent failed: {st}"
                if st.state == TaskState.COMPLETED:
                    break
                assert time.monotonic() < dl
                time.sleep(0.05)

            assert st.output == {
                "escalation_rejected": True,
                "child_blocked": True,
                "child_code": "TAINT_POLICY_BLOCKED",
            }
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
