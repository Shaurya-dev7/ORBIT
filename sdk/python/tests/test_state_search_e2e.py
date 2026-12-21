"""Python SDK & CLI E2E tests for Smart Shared-Memory Search (`POST /v1/state/search`)
and 1-Level Progressive Disclosure.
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
from uuid import uuid4

from orbit_sdk import OrbitClient, TaskState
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
from orbit_sdk import ConflictPolicy, StateAcl, StateScope, TaskContext


def search_worker(ctx: TaskContext) -> dict[str, Any]:
    wf_id = str(ctx.input["workflow_id"])
    big_text = "adaptive peak-ewma circuit breaker recovery " + ("x" * 9000)
    ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "ewma_report",
        {"detail": big_text},
        conflict_policy=ConflictPolicy.REJECT_STALE,
        summary="Peak-EWMA circuit breaker recovery guide",
        tags=["routing", "ewma"],
    )
    ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "private_secret",
        {"secret": "ewma secret-token-42"},
        conflict_policy=ConflictPolicy.REJECT_STALE,
        acl=StateAcl(owner="only-other-owner", readers=[], writers=[]),
        summary="Private secret-token-42",
        tags=["secret"],
    )

    res = ctx.state_search(
        "circuit breaker recovery",
        scope_kind=StateScope.WORKFLOW,
        scope_id=wf_id,
        tags=["ewma"],
    )
    secret_res = ctx.state_search(
        "secret-token-42",
        scope_kind=StateScope.WORKFLOW,
        scope_id=wf_id,
    )

    detail_len = 0
    if res.hits and res.hits[0].artifact_ref:
        entry = ctx.state_read(StateScope.WORKFLOW, wf_id, res.hits[0].key)
        detail_len = len(entry.value["detail"])

    return {
        "total_hits": res.total_hits,
        "top_key": res.hits[0].key if res.hits else None,
        "byte_len": res.hits[0].byte_len if res.hits else 0,
        "artifact_ref": res.hits[0].artifact_ref if res.hits else None,
        "detail_len": detail_len,
        "secret_hits": secret_res.total_hits,
    }
'''


def test_python_state_search_progressive_disclosure_acl_and_cli_e2e(tmp_path: Path) -> None:
    (tmp_path / "py_search_agent.py").write_text(AGENT_MODULE, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "orbit_data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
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
        with OrbitClient(base_url=base_url, timeout=10.0) as client:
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
                    capability={"kind": "state_read", "namespace": "workflow.*"},
                    expires_at=exp,
                ),
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability={"kind": "state_write", "namespace": "workflow.*"},
                    expires_at=exp,
                ),
            ]
            aid = uuid4()
            client.register_agent(
                agent_id=aid,
                version="1.0.0",
                name="py-search-agent",
                runtime="python",
                entrypoint="py_search_agent:search_worker",
                capability_ceiling=caps,
            )

            wf_id = uuid4()
            t = client.submit_task(
                workflow_id=wf_id,
                agent_id=aid,
                agent_version="1.0.0",
                idempotency_key="py-search-1",
                input_data={"workflow_id": str(wf_id)},
                requested_capabilities=caps,
            )

            deadline = time.monotonic() + 15.0
            final = None
            while time.monotonic() < deadline:
                cur = client.get_task(t.task_id)
                if cur.state in (TaskState.COMPLETED, TaskState.FAILED):
                    final = cur
                    break
                time.sleep(0.1)

            assert final is not None and final.state == TaskState.COMPLETED, (
                f"task failed or timed out: {final}; events={client.get_events(t.task_id).events}"
            )
            assert final.output["total_hits"] == 1
            assert final.output["top_key"] == "ewma_report"
            assert final.output["byte_len"] > 8192
            assert str(final.output["artifact_ref"]).startswith("orbit://artifact/")
            assert final.output["detail_len"] > 8192
            assert final.output["secret_hits"] == 0

            # CLI verification: `orbit state search`
            cli_out = subprocess.check_output(
                [
                    str(_bin("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "state",
                    "search",
                    "circuit breaker",
                    "--scope-kind",
                    "workflow",
                    "--scope-id",
                    str(wf_id),
                    "--tag",
                    "ewma",
                ],
                text=True,
                timeout=10.0,
            )
            cli_json = json.loads(cli_out)
            assert cli_json["total_hits"] == 1
            assert cli_json["hits"][0]["key"] == "ewma_report"

            # Phase U2: Hybrid Memory (BM25 + Vector RRF) via Python SDK
            vec_agent = uuid4()
            vec_code = '''
from orbit_sdk import ConflictPolicy, StateScope, TaskContext

def vec_worker(ctx: TaskContext):
    wf_id = ctx.input["workflow_id"]
    ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "pod_resiliency",
        {"insight": "Kubernetes pod eviction mitigation via PDB"},
        conflict_policy=ConflictPolicy.REJECT_STALE,
        summary="Orchestrator node drain resiliency notes",
        tags=["vec-u2"],
        embedding=[0.95, 0.25, -0.1, 0.05],
        embedding_model="text-embed-u2",
    )
    res = ctx.state_search(
        "completely_unrelated_query_token",
        scope_kind=StateScope.WORKFLOW,
        scope_id=wf_id,
        tags=["vec-u2"],
        hydrate_top_k=2,
        query_embedding=[0.94, 0.26, -0.09, 0.06],
    )
    return {
        "total_hits": res.total_hits,
        "top_key": res.hits[0].key,
        "match_mode": res.hits[0].match_mode,
        "vector_score": res.hits[0].vector_score,
        "hydrated_value": res.hits[0].hydrated_value,
    }
'''
            (tmp_path / "py_vec_agent.py").write_text(vec_code, encoding="utf-8")
            client.register_agent(
                agent_id=vec_agent,
                version="1.0.0",
                name="py-vec-agent",
                runtime="python",
                entrypoint="py_vec_agent:vec_worker",
                capability_ceiling=caps,
            )
            vec_caps = [
                CapabilityGrantDto(
                    grant_id=uuid4(),
                    capability=c.capability,
                    expires_at=c.expires_at,
                )
                for c in caps
            ]
            t_vec = client.submit_task(
                workflow_id=wf_id,
                agent_id=vec_agent,
                agent_version="1.0.0",
                idempotency_key="py-vec-1",
                input_data={"workflow_id": str(wf_id)},
                requested_capabilities=vec_caps,
            )
            v_deadline = time.monotonic() + 15.0
            v_final = None
            while time.monotonic() < v_deadline:
                cur = client.get_task(t_vec.task_id)
                if cur.state in (TaskState.COMPLETED, TaskState.FAILED):
                    v_final = cur
                    break
                time.sleep(0.1)
            assert v_final is not None and v_final.state == TaskState.COMPLETED
            assert v_final.output["total_hits"] == 1
            assert v_final.output["top_key"] == "pod_resiliency"
            assert v_final.output["match_mode"] in ("vector", "hybrid_rrf")
            assert v_final.output["vector_score"] > 0.99
            assert v_final.output["hydrated_value"]["insight"] == (
                "Kubernetes pod eviction mitigation via PDB"
            )
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5.0)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
