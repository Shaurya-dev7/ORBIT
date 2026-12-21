"""End-to-end Python SDK + CLI test for Phase 6.1 multi-tenancy, RBAC, and audit export."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from uuid import uuid4

import pytest

from orbit_sdk import BudgetLimits, OrbitClient
from orbit_sdk.errors import TenantAccessDeniedError, UnauthenticatedError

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


def test_python_sdk_multitenancy_auth_and_audit_export(tmp_path: Path) -> None:
    port = _free_port()
    bind_addr = f"127.0.0.1:{port}"
    base_url = f"http://{bind_addr}"
    data_dir = tmp_path / "orbit_data"
    bootstrap_key = "orb_bootstrap_admin_test_key_12345"

    env = os.environ.copy()
    env["ORBIT_BIND_ADDR"] = bind_addr
    env["ORBIT_DATA_DIR"] = str(data_dir)
    env["ORBIT_MAX_CONCURRENCY"] = "2"

    log_file = (tmp_path / "orbitd.log").open("w+", encoding="utf-8")
    proc = subprocess.Popen(
        [
            str(_bin_path("orbitd")),
            "--auth-mode",
            "hybrid",
            "--bootstrap-admin-key",
            bootstrap_key,
        ],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    try:
        unauth = OrbitClient(base_url=base_url)
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            try:
                h = unauth.health()
                if h.status == "ok":
                    assert h.auth_mode == "hybrid"
                    break
            except Exception:
                time.sleep(0.15)
        else:
            raise AssertionError("orbitd failed to become healthy")

        with pytest.raises(UnauthenticatedError):
            unauth.list_agents()
        unauth.close()

        with OrbitClient(base_url=base_url, api_key=bootstrap_key) as admin:
            admin.create_tenant(tenant_id="py-acme", display_name="Py Acme")
            admin.create_tenant(tenant_id="py-globex", display_name="Py Globex")
            acme_key_resp = admin.create_api_key(
                tenant_id="py-acme", name="acme-dev", roles=["developer"]
            )
            globex_key_resp = admin.create_api_key(
                tenant_id="py-globex", name="globex-admin", roles=["admin"]
            )
            acme_tok = acme_key_resp["plaintext_key"]
            globex_tok = globex_key_resp["plaintext_key"]

            audit = admin.export_audit(limit=100)
            assert audit["tenant_id"] == "default"
            assert len(audit["bundle_digest"]) == 64

            # Verify CLI `orbit audit export --json` with `--api-key`
            orbit_cli = _bin_path("orbit")
            cli_out = subprocess.check_output(
                [
                    str(orbit_cli),
                    "--url",
                    base_url,
                    "--api-key",
                    bootstrap_key,
                    "--json",
                    "audit",
                    "export",
                ],
                text=True,
            )
            parsed_cli = json.loads(cli_out)
            assert parsed_cli["tenant_id"] == "default"
            assert len(parsed_cli["bundle_digest"]) == 64

        with (
            OrbitClient(base_url=base_url, api_key=acme_tok) as acme,
            OrbitClient(base_url=base_url, api_key=globex_tok) as globex,
        ):
            agent_id = uuid4()
            acme.register_agent(
                agent_id=agent_id,
                version="1.0.0",
                name="py-acme-agent",
                runtime="mock",
                entrypoint="mock:ok",
                capability_ceiling=[],
                default_budget=BudgetLimits(),
            )
            task = acme.submit_task(
                workflow_id=uuid4(),
                agent_id=agent_id,
                agent_version="1.0.0",
                idempotency_key="py-k-1",
                input_data={"x": 1},
            )
            assert len(acme.list_agents()) == 1
            assert len(globex.list_agents()) == 0

            with pytest.raises(TenantAccessDeniedError):
                globex.get_task(task.task_id)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
