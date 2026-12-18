"""Python SDK & CLI E2E tests for Phase 3 Step 3.3:
Versioned Shared Blackboard (`state_write`, `state_read`, `state_tx`),
TTL Resource Leases (`acquire_lease`, `renew_lease`, `release_lease`),
and `orbit state` / `orbit leases` CLI inspection.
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

from orbit_sdk import (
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
from orbit_sdk import (
    ConflictPolicy,
    LeaseRequiredError,
    StateConflictError,
    StateScope,
    TaskContext,
)

def producer_agent(ctx: TaskContext) -> dict[str, Any]:
    wf_id = str(ctx.input["workflow_id"])

    # Acquire lease -> write ExclusiveLock key -> release lease
    rk = f"state:workflow:{wf_id}:exclusive_note"
    try:
        ctx.state_write(
            StateScope.WORKFLOW,
            wf_id,
            "exclusive_note",
            {"step": "should_fail"},
            expected_version=0,
            conflict_policy=ConflictPolicy.EXCLUSIVE_LOCK,
        )
        raise AssertionError("expected LeaseRequiredError without lease")
    except LeaseRequiredError:
        pass

    lease = ctx.acquire_lease(rk, ttl_seconds=30)
    renewed = ctx.renew_lease(rk, ttl_seconds=45)
    entry = ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "exclusive_note",
        {"step": "produced", "token": renewed.fencing_token},
        expected_version=0,
        conflict_policy=ConflictPolicy.EXCLUSIVE_LOCK,
    )
    ctx.release_lease(rk)

    # Atomic multi-key transaction (with rollback proof first, then clean commit)
    try:
        ctx.state_tx([
            {
                "op": "put",
                "scope": StateScope.WORKFLOW,
                "scope_id": wf_id,
                "key": "tx_alpha",
                "value": {"ok": True},
                "expected_version": 0,
            },
            {
                "op": "put",
                "scope": StateScope.WORKFLOW,
                "scope_id": wf_id,
                "key": "exclusive_note",
                "value": {"bad": True},
                "expected_version": 999,
            },
        ])
        raise AssertionError("expected rollback on stale/lease failure")
    except (StateConflictError, LeaseRequiredError):
        pass

    tx_res = ctx.state_tx([
        {
            "op": "put",
            "scope": StateScope.WORKFLOW,
            "scope_id": wf_id,
            "key": "tx_alpha",
            "value": {"stage": "alpha", "count": 42},
            "expected_version": 0,
        },
        {
            "op": "put",
            "scope": StateScope.WORKFLOW,
            "scope_id": wf_id,
            "key": "tx_beta",
            "value": {"stage": "beta"},
            "expected_version": 0,
        },
    ])
    return {
        "exclusive_version": entry.version,
        "fencing_token": lease.fencing_token,
        "tx_keys": [r.key for r in tx_res.results],
    }

def consumer_agent(ctx: TaskContext) -> dict[str, Any]:
    wf_id = str(ctx.input["workflow_id"])
    alpha = ctx.state_read(StateScope.WORKFLOW, wf_id, "tx_alpha")
    note = ctx.state_read(StateScope.WORKFLOW, wf_id, "exclusive_note")

    # Acquire a separate lease and leave it held briefly -> or test acquire+write via CAS
    next_alpha = ctx.state_write(
        StateScope.WORKFLOW,
        wf_id,
        "tx_alpha",
        {"stage": "alpha_consumed", "count": alpha.value["count"] + 8},
        expected_version=alpha.version,
        conflict_policy=ConflictPolicy.REJECT_STALE,
    )
    # Also acquire a lease to verify active lease + release cleanly
    worker_lease = ctx.acquire_lease(f"state:workflow:{wf_id}:consumer_slot", ttl_seconds=60)
    return {
        "note_token": note.value["token"],
        "updated_alpha_version": next_alpha.version,
        "updated_count": next_alpha.value["count"],
        "consumer_fencing_token": worker_lease.fencing_token,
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


def test_python_blackboard_tx_leases_and_cli_e2e(tmp_path: Path) -> None:
    agent_dir = tmp_path / "agents"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "bb_agents.py").write_text(AGENT_MODULE, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_MAX_CONCURRENCY"] = "2"
    env["ORBIT_PYTHON_BIN"] = sys.executable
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

            prod_aid = uuid4()
            cons_aid = uuid4()
            wf_id = uuid4()
            exp = datetime.now(UTC) + timedelta(hours=1)

            def _make_caps() -> list[CapabilityGrantDto]:
                return [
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

            for aid, name, ep in [
                (prod_aid, "py-bb-producer", "bb_agents:producer_agent"),
                (cons_aid, "py-bb-consumer", "bb_agents:consumer_agent"),
            ]:
                client.register_agent(
                    agent_id=aid,
                    version="1.0.0",
                    name=name,
                    runtime="python",
                    entrypoint=ep,
                    capability_ceiling=_make_caps(),
                )

            p_task = client.submit_task(
                workflow_id=wf_id,
                agent_id=prod_aid,
                agent_version="1.0.0",
                idempotency_key="bb-prod-1",
                input_data={"workflow_id": str(wf_id)},
                requested_capabilities=_make_caps(),
            )
            p_res = _wait_completed(client, p_task.task_id)
            assert p_res.output == {
                "exclusive_version": 1,
                "fencing_token": 1,
                "tx_keys": ["tx_alpha", "tx_beta"],
            }

            c_task = client.submit_task(
                workflow_id=wf_id,
                agent_id=cons_aid,
                agent_version="1.0.0",
                idempotency_key="bb-cons-1",
                input_data={"workflow_id": str(wf_id)},
                requested_capabilities=_make_caps(),
            )
            c_res = _wait_completed(client, c_task.task_id)
            assert c_res.output == {
                "note_token": 1,
                "updated_alpha_version": 2,
                "updated_count": 50,
                "consumer_fencing_token": 1,
            }

            # Verify CLI inspection: `orbit state list --json`, `orbit state get --json`,
            # and `orbit leases list --json`
            cli_list = subprocess.run(
                [
                    str(_bin("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "state",
                    "list",
                    "--scope",
                    "workflow",
                    "--scope-id",
                    str(wf_id),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            summaries = json.loads(cli_list.stdout)
            keys = {item["key"] for item in summaries}
            assert keys == {"exclusive_note", "tx_alpha", "tx_beta"}

            cli_get = subprocess.run(
                [
                    str(_bin("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "state",
                    "get",
                    "--scope",
                    "workflow",
                    "--scope-id",
                    str(wf_id),
                    "--key",
                    "tx_alpha",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            alpha_json = json.loads(cli_get.stdout)
            assert alpha_json["version"] == 2
            assert alpha_json["value"] == {"stage": "alpha_consumed", "count": 50}

            # consumer_task is completed so its lease was reaped cleanly on `/v1/leases`
            cli_leases = subprocess.run(
                [
                    str(_bin("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "leases",
                    "list",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            leases_json = json.loads(cli_leases.stdout)
            assert isinstance(leases_json, list)
            assert len(leases_json) == 0
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
