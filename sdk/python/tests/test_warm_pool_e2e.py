"""E2E tests verifying warm multiplexed Python worker pools, isolation, and crash recovery."""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from uuid import uuid4

from orbit_sdk import OrbitClient, TaskPriority, TaskState

REPO_ROOT = Path(__file__).resolve().parents[3]


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _orbitd_bin() -> Path:
    name = "orbitd.exe" if sys.platform == "win32" else "orbitd"
    candidate = REPO_ROOT / "target" / "debug" / name
    if not candidate.exists():
        raise FileNotFoundError(
            f"{candidate} not found — run `cargo build --workspace` before pytest"
        )
    return candidate


def test_warm_python_pool_multiplexes_reuses_pids_and_recovers(tmp_path: Path) -> None:
    probe_file = tmp_path / "warm_probe.py"
    probe_file.write_text(
        '''from __future__ import annotations
import os
import time
from typing import Any
from orbit_sdk import TaskContext

def echo(ctx: TaskContext) -> dict[str, Any]:
    assert "OPENAI_API_KEY" not in os.environ, "secret leaked into warm worker"
    res = ctx.step("compute", lambda: {"v": ctx.input["val"], "tid": str(ctx.task_id)})
    time.sleep(0.02)
    return {
        "pid": os.getpid(),
        "tid": res["tid"],
        "val": res["v"],
        "epoch": ctx.attempt_epoch,
        "executed_steps": list(ctx.executed_steps),
    }

def crash_once(ctx: TaskContext) -> dict[str, Any]:
    first = ctx.step("before_crash", lambda: {"ok": True, "at_epoch": ctx.attempt_epoch})
    if ctx.attempt_epoch == 1:
        os._exit(1)
    second = ctx.step("after_crash", lambda: {"done": True})
    return {
        "pid": os.getpid(),
        "first": first,
        "second": second,
        "epoch": ctx.attempt_epoch,
        "executed_steps": list(ctx.executed_steps),
    }
''',
        encoding="utf-8",
    )

    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_PYTHON_BIN"] = sys.executable
    env["ORBIT_MAX_CONCURRENCY"] = "4"
    env["ORBIT_WARM_POOL"] = "1"
    env["ORBIT_WARM_MAX_CONCURRENT"] = "4"
    env["OPENAI_API_KEY"] = "sk-warm-secret-must-never-leak"

    sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
    existing_pp = env.get("PYTHONPATH", "")
    parts = [str(tmp_path), sdk_dir]
    if existing_pp:
        parts.append(existing_pp)
    env["PYTHONPATH"] = os.pathsep.join(parts)

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [str(_orbitd_bin())],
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

            echo_agent = uuid4()
            crash_agent = uuid4()
            client.register_agent(
                agent_id=echo_agent,
                version="1.0.0",
                name="warm-echo",
                runtime="python",
                entrypoint="warm_probe:echo",
            )
            client.register_agent(
                agent_id=crash_agent,
                version="1.0.0",
                name="warm-crash",
                runtime="python",
                entrypoint="warm_probe:crash_once",
            )

            wf_id = uuid4()
            tids = []
            for i in range(10):
                t = client.submit_task(
                    workflow_id=wf_id,
                    agent_id=echo_agent,
                    agent_version="1.0.0",
                    idempotency_key=f"warm-echo-{i}",
                    input_data={"val": f"item-{i}"},
                    priority=TaskPriority.NORMAL,
                )
                tids.append((i, t.task_id))

            # Wait for all 10 tasks to complete
            done_outputs = {}
            deadline = time.monotonic() + 20.0
            while len(done_outputs) < 10:
                for i, tid in tids:
                    if tid in done_outputs:
                        continue
                    t = client.get_task(tid)
                    assert t.state != TaskState.FAILED, f"task {tid} failed unexpectedly"
                    if t.state == TaskState.COMPLETED:
                        done_outputs[tid] = (i, t.output)
                if len(done_outputs) < 10:
                    assert (
                        time.monotonic() < deadline
                    ), f"timed out: {len(done_outputs)}/10 completed"
                    time.sleep(0.05)

            pids = set()
            for idx, out in done_outputs.values():
                assert out is not None
                assert out["val"] == f"item-{idx}"
                pids.add(out["pid"])

            # Warm pool must reuse PID(s) rather than spawning 10 processes
            assert len(pids) <= 4, f"expected <= 4 warm PIDs for 10 tasks, saw {pids}"

            # Now test hard os._exit(1) crash inside warm worker + clean epoch=2 recovery
            crash_task = client.submit_task(
                workflow_id=wf_id,
                agent_id=crash_agent,
                agent_version="1.0.0",
                idempotency_key="warm-crash-once",
                input_data={},
            )
            deadline = time.monotonic() + 20.0
            while True:
                st = client.get_task(crash_task.task_id)
                assert st.state != TaskState.FAILED
                if st.state == TaskState.COMPLETED:
                    break
                assert time.monotonic() < deadline, f"crash recovery timed out: {st}"
                time.sleep(0.05)

            assert st.attempt_epoch == 2
            assert st.output is not None
            assert st.output["first"]["at_epoch"] == 1
            assert st.output["second"]["done"] is True
            # Step 1 replayed from checkpoint on epoch 2
            assert st.output["executed_steps"] == ["after_crash"]

            # Follow-up echo task works cleanly after worker crash replacement
            after_task = client.submit_task(
                workflow_id=wf_id,
                agent_id=echo_agent,
                agent_version="1.0.0",
                idempotency_key="warm-echo-after-crash",
                input_data={"val": "post-crash"},
            )
            deadline = time.monotonic() + 10.0
            while True:
                st2 = client.get_task(after_task.task_id)
                if st2.state == TaskState.COMPLETED:
                    break
                assert time.monotonic() < deadline
                time.sleep(0.05)
            assert st2.output is not None
            assert st2.output["val"] == "post-crash"
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
