"""Direct Python vs. Python-through-ORBIT benchmark using the local Mock LLM Server ($0)."""

from __future__ import annotations

import json
import os
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

import httpx

REPO_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO_ROOT / "sdk" / "python" / "src"))

from orbit_sdk import ExecutionMode, OrbitClient, TaskPriority, TaskState  # noqa: E402
from orbit_sdk.models import CapabilityGrantDto  # noqa: E402


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _orbitd_release_bin() -> Path:
    name = "orbitd.exe" if sys.platform == "win32" else "orbitd"
    rel = REPO_ROOT / "target" / "release" / name
    if rel.exists():
        return rel
    return REPO_ROOT / "target" / "debug" / name


def _get_rss_mb(pid: int) -> float | None:
    if sys.platform == "win32":
        try:
            out = subprocess.check_output(
                ["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"],
                text=True,
                timeout=5,
            ).strip()
            if out and not out.startswith("INFO:"):
                # "orbitd.exe","1234","Console","1","18,432 K"
                mem_field = out.split(",")[-1].strip().strip('"')
                kb = int(mem_field.replace("K", "").replace(",", "").strip())
                return round(kb / 1024.0, 2)
        except Exception:
            return None
    return None


def _summarize(samples_ms: list[float]) -> dict[str, float | int]:
    s = sorted(samples_ms)
    n = len(s)
    p50 = s[n // 2]
    p95_idx = min(n - 1, max(0, int(n * 0.95) - 1))
    p95 = s[p95_idx]
    return {
        "samples": n,
        "p50_ms": round(p50, 3),
        "p95_ms": round(p95, 3),
        "mean_ms": round(statistics.mean(s), 3),
    }


AGENT_CODE = """
from orbit_sdk import TaskContext

def bench_two_step(ctx: TaskContext):
    s1 = ctx.step("prep", lambda: {"ok": True})
    r1 = ctx.llm("llm_1", "gpt-4o-mini", [{"role": "user", "content": ctx.input["p"]}], max_tokens=16)
    return {"s1": s1, "reply": r1["choices"][0]["message"]["content"]}
"""


def _wait_terminal(client: OrbitClient, task_id, timeout: float = 15.0):
    deadline = time.monotonic() + timeout
    while True:
        task = client.get_task(task_id)
        if task.state in (TaskState.COMPLETED, TaskState.FAILED, TaskState.CANCELLED):
            return task
        assert time.monotonic() < deadline
        time.sleep(0.01)


def main() -> None:
    class MockLlmHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            _ = self.rfile.read(length)
            payload = json.dumps(
                {
                    "id": "chatcmpl-pybench",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 2},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, format: str, *args: object) -> None:
            return

    mock_srv = ThreadingHTTPServer(("127.0.0.1", 0), MockLlmHandler)
    mock_port = mock_srv.server_address[1]
    threading.Thread(target=mock_srv.serve_forever, daemon=True).start()
    mock_url = f"http://127.0.0.1:{mock_port}/chat/completions"

    # 1. Direct Python baseline (10 iterations)
    direct_ms: list[float] = []
    with httpx.Client(timeout=10.0) as hc:
        for i in range(10):
            t0 = time.perf_counter()
            r = hc.post(
                mock_url,
                json={"model": "gpt-4o-mini", "messages": [{"role": "user", "content": f"p{i}"}]},
            )
            r.raise_for_status()
            direct_ms.append((time.perf_counter() - t0) * 1000.0)

    # 2. Through ORBIT (`orbitd` + `orbit_sdk`)
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        agent_dir = tmp_path / "agent_mod"
        agent_dir.mkdir(parents=True, exist_ok=True)
        (agent_dir / "py_bench_agent.py").write_text(AGENT_CODE, encoding="utf-8")

        port = _free_port()
        bind_addr = f"127.0.0.1:{port}"
        base_url = f"http://{bind_addr}"

        env = os.environ.copy()
        env["ORBIT_BIND_ADDR"] = bind_addr
        env["ORBIT_DATA_DIR"] = str(tmp_path / "orbit_data")
        env["ORBIT_PYTHON_BIN"] = sys.executable
        env["ORBIT_MAX_CONCURRENCY"] = "4"
        env["ORBIT_LLM_UPSTREAM_URL"] = f"http://127.0.0.1:{mock_port}"
        sdk_dir = str(REPO_ROOT / "sdk" / "python" / "src")
        env["PYTHONPATH"] = os.pathsep.join([str(agent_dir), sdk_dir, env.get("PYTHONPATH", "")])

        log_f = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
        proc = subprocess.Popen(
            [str(_orbitd_release_bin())],
            env=env,
            stdout=log_f,
            stderr=subprocess.STDOUT,
        )

        live_ms: list[float] = []
        replay_ms: list[float] = []
        rss_mb: float | None = None
        try:
            with OrbitClient(base_url=base_url, timeout=10.0) as client:
                deadline = time.monotonic() + 10.0
                while True:
                    try:
                        if client.health().status == "ok":
                            break
                    except Exception:
                        if time.monotonic() > deadline:
                            raise
                        time.sleep(0.05)

                agent_id = uuid4()
                wf_id = uuid4()
                expires = datetime.now(UTC) + timedelta(hours=1)
                caps = [
                    CapabilityGrantDto(
                        grant_id=uuid4(),
                        capability={"kind": "llm", "model": "gpt-4o-mini"},
                        expires_at=expires,
                    )
                ]
                client.register_agent(
                    agent_id=agent_id,
                    version="1.0.0",
                    name="py-bench",
                    runtime="python",
                    entrypoint="py_bench_agent:bench_two_step",
                    capability_ceiling=caps,
                )

                source_id = None
                for i in range(10):
                    task_caps = [
                        CapabilityGrantDto(
                            grant_id=uuid4(),
                            capability={"kind": "llm", "model": "gpt-4o-mini"},
                            expires_at=expires,
                        )
                    ]
                    t0 = time.perf_counter()
                    t = client.submit_task(
                        workflow_id=wf_id,
                        agent_id=agent_id,
                        agent_version="1.0.0",
                        idempotency_key=f"pybench-live-{i}",
                        input_data={"p": f"p{i}"},
                        priority=TaskPriority.NORMAL,
                        requested_capabilities=task_caps,
                    )
                    done = _wait_terminal(client, t.task_id)
                    assert done.state == TaskState.COMPLETED
                    live_ms.append((time.perf_counter() - t0) * 1000.0)
                    source_id = t.task_id

                for _ in range(5):
                    t0 = time.perf_counter()
                    rep = client.replay_execution(
                        source_id, mode=ExecutionMode.RECORDED_REPLAY
                    )
                    done = _wait_terminal(client, rep.replay_task_id)
                    assert done.state == TaskState.COMPLETED
                    replay_ms.append((time.perf_counter() - t0) * 1000.0)

                rss_mb = _get_rss_mb(proc.pid)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
            log_f.close()
            mock_srv.shutdown()
            mock_srv.server_close()

    py_report = {
        "direct_python_httpx": _summarize(direct_ms),
        "orbit_python_live_e2e": _summarize(live_ms),
        "orbit_python_recorded_replay_e2e": _summarize(replay_ms),
        "orbitd_rss_mb": rss_mb,
    }
    target_dir = REPO_ROOT / "target"
    target_dir.mkdir(exist_ok=True)
    (target_dir / "python_benchmark_report.json").write_text(
        json.dumps(py_report, indent=2), encoding="utf-8"
    )

    rust_path = target_dir / "rust_benchmark_report.json"
    combined = {"python": py_report}
    if rust_path.exists():
        combined["rust"] = json.loads(rust_path.read_text(encoding="utf-8"))
    (target_dir / "benchmark_report.json").write_text(
        json.dumps(combined, indent=2), encoding="utf-8"
    )
    print(json.dumps(combined, indent=2))


if __name__ == "__main__":
    main()
