"""Python SDK & CLI E2E tests for Phase 3 Step 3.4:
Typed Mailboxes, Pub-Sub Topics, Schema Validation, Dead-Letter Queues,
`RestartSubtree` Supervision, and `orbit dlq list` CLI inspection.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from uuid import uuid4

from orbit_sdk import (
    OrbitClient,
    TaskState,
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


AGENT_MODULE = '''from __future__ import annotations
from typing import Any
from orbit_sdk import (
    MessageSchemaInvalidError,
    MessageStatus,
    TaskContext,
)

JOB_SCHEMA = {
    "type": "object",
    "required": ["job_id", "payload"],
    "properties": {
        "job_id": {"type": "string"},
        "payload": {"type": "string"},
    },
}

def publisher_agent(ctx: TaskContext) -> dict[str, Any]:
    # Subscribe two mailboxes to workflow pub-sub topic
    ctx.subscribe_topic("events.jobs", mailbox_id="sub-ok")
    ctx.subscribe_topic("events.jobs", mailbox_id="sub-dlq")

    # Verify fail-closed schema validation
    try:
        ctx.send_message(
            recipient_mailbox="sub-ok",
            message_type="job.created",
            payload={"job_id": 123},
            schema=JOB_SCHEMA,
        )
        raise AssertionError("expected MessageSchemaInvalidError for bad schema")
    except MessageSchemaInvalidError:
        pass

    pub = ctx.publish_topic(
        topic="events.jobs",
        message_type="job.created",
        payload={"job_id": "job-42", "payload": "compute-step"},
        schema=JOB_SCHEMA,
        max_deliveries=2,
        ttl_seconds=300,
    )
    return {"published_count": pub.published_count}

def consumer_ok_agent(ctx: TaskContext) -> dict[str, Any]:
    msgs = ctx.receive_messages(mailbox_id="sub-ok", limit=5)
    assert len(msgs) == 1, f"expected 1 message, got {len(msgs)}"
    msg = msgs[0]
    assert msg.status == MessageStatus.DELIVERED
    assert msg.payload["job_id"] == "job-42"
    acked = ctx.ack_message(msg.message_id)
    assert acked.status == MessageStatus.ACKED

    # Forward direct acked confirmation to coordinator inbox
    direct = ctx.send_message(
        recipient_mailbox="coordinator-inbox",
        message_type="job.done",
        payload={"job_id": msg.payload["job_id"], "status": "ok"},
        idempotency_key=f"done-{ctx.task_id}",
    )
    return {"acked_id": str(acked.message_id), "direct_id": str(direct.message_id)}

def consumer_dlq_agent(ctx: TaskContext) -> dict[str, Any]:
    # Exhaust max_deliveries=2 via two explicit nacks -> DeadLettered
    msgs1 = ctx.receive_messages(mailbox_id="sub-dlq", limit=5)
    assert len(msgs1) == 1
    mid = msgs1[0].message_id
    n1 = ctx.nack_message(mid, reason="transient parse failure")
    assert n1.status == MessageStatus.PENDING

    msgs2 = ctx.receive_messages(mailbox_id="sub-dlq", limit=5)
    assert len(msgs2) == 1
    assert msgs2[0].delivery_attempts == 2
    n2 = ctx.nack_message(mid, reason="permanent failure")
    assert n2.status == MessageStatus.DEAD_LETTERED
    assert n2.dlq_reason == "max_deliveries_exceeded"
    return {"dlq_message_id": str(mid), "dlq_reason": n2.dlq_reason}

def flaky_agent(ctx: TaskContext) -> dict[str, Any]:
    fail_until = int(ctx.input.get("fail_until_epoch", 2))
    if ctx.attempt_epoch < fail_until:
        raise RuntimeError(f"simulated failure on epoch {ctx.attempt_epoch}")
    return {"recovered_on_epoch": ctx.attempt_epoch}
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


def test_python_mailboxes_dlq_supervision_and_cli_e2e(tmp_path: Path) -> None:
    agent_dir = tmp_path / "agents"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "msg_agents.py").write_text(AGENT_MODULE, encoding="utf-8")

    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    data_dir = tmp_path / "data"
    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = f"127.0.0.1:{port}"
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_MAX_CONCURRENCY"] = "4"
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

            pub_aid = uuid4()
            ok_aid = uuid4()
            dlq_aid = uuid4()
            flaky_aid = uuid4()
            for aid, name, ep in [
                (pub_aid, "py-pub", "msg_agents:publisher_agent"),
                (ok_aid, "py-ok", "msg_agents:consumer_ok_agent"),
                (dlq_aid, "py-dlq", "msg_agents:consumer_dlq_agent"),
                (flaky_aid, "py-flaky", "msg_agents:flaky_agent"),
            ]:
                client.register_agent(
                    agent_id=aid,
                    version="1.0.0",
                    name=name,
                    runtime="python",
                    entrypoint=ep,
                    capability_ceiling=[],
                )

            wf_id = uuid4()
            t_pub = client.submit_task(
                workflow_id=wf_id,
                agent_id=pub_aid,
                agent_version="1.0.0",
                idempotency_key="msg-pub-1",
                input_data={},
            )
            pub_res = _wait_completed(client, t_pub.task_id)
            assert pub_res.output == {"published_count": 2}

            t_ok = client.submit_task(
                workflow_id=wf_id,
                agent_id=ok_aid,
                agent_version="1.0.0",
                idempotency_key="msg-ok-1",
                input_data={},
            )
            ok_res = _wait_completed(client, t_ok.task_id)
            assert ok_res.output and "acked_id" in ok_res.output

            t_dlq = client.submit_task(
                workflow_id=wf_id,
                agent_id=dlq_aid,
                agent_version="1.0.0",
                idempotency_key="msg-dlq-1",
                input_data={},
            )
            dlq_res = _wait_completed(client, t_dlq.task_id)
            assert dlq_res.output["dlq_reason"] == "max_deliveries_exceeded"

            # Verify SDK DLQ list & `orbit dlq list --json` CLI
            sdk_dlq = client.list_dlq(workflow_id=wf_id)
            assert len(sdk_dlq) == 1
            assert str(sdk_dlq[0].message_id) == dlq_res.output["dlq_message_id"]

            cli_dlq = subprocess.run(
                [
                    str(_bin("orbit")),
                    "--url",
                    base_url,
                    "--json",
                    "dlq",
                    "list",
                    "--workflow-id",
                    str(wf_id),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            cli_rows = json.loads(cli_dlq.stdout)
            assert len(cli_rows) == 1
            assert cli_rows[0]["dlq_reason"] == "max_deliveries_exceeded"

            # Verify RestartSubtree supervision on a separate workflow
            wf_sup = uuid4()
            t_flaky = client.submit_task(
                workflow_id=wf_sup,
                agent_id=flaky_aid,
                agent_version="1.0.0",
                idempotency_key="sup-flaky-1",
                input_data={"fail_until_epoch": 2},
                supervision_policy={"kind": "restart_subtree", "max_restarts": 2},
            )
            flaky_done = _wait_completed(client, t_flaky.task_id)
            assert flaky_done.attempt_epoch == 2
            assert flaky_done.supervision_restarts == 1
            assert flaky_done.output == {"recovered_on_epoch": 2}

            # Verify explicit supervision policy update on workflow
            client.set_supervision_policy(wf_sup, {"kind": "fail_workflow"})
            wf_summary = client.get_workflow(wf_sup)
            assert wf_summary.supervision_policy == {"kind": "fail_workflow"}
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
