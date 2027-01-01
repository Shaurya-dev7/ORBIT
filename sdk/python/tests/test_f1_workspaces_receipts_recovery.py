"""Contract & mock-HTTP tests for Feature 1 (Workspaces, Receipts, Recovery) in orbit_sdk."""

from __future__ import annotations

import asyncio
import json

import httpx
import pytest

from orbit_sdk import (
    AsyncOrbitClient,
    ExecuteRecoveryResponse,
    HonestReplayResponse,
    OrbitClient,
    OrbitError,
    RecoveryPreviewResponse,
    RunReceiptEnvelope,
    VerifyReceiptResponse,
    WorkspaceCommitResponse,
    WorkspaceDto,
)


def _transport_for_f1() -> httpx.MockTransport:
    def handler(request: httpx.Request) -> httpx.Response:
        path = request.url.path
        if request.method == "POST" and path == "/v1/workspaces":
            return httpx.Response(
                201,
                json={
                    "workspace_id": "ws-1",
                    "tenant_id": "default",
                    "name": "repo",
                    "root_path": "/tmp/repo",
                    "enforcement_policy": "allow_dev_fallback",
                },
            )
        if request.method == "GET" and path == "/v1/workspaces":
            return httpx.Response(
                200,
                json={
                    "workspaces": [
                        {
                            "workspace_id": "ws-1",
                            "tenant_id": "default",
                            "name": "repo",
                            "root_path": "/tmp/repo",
                            "enforcement_policy": "allow_dev_fallback",
                        }
                    ]
                },
            )
        if request.method == "POST" and path == "/v1/workspaces/ws-1/read":
            assert request.headers.get("x-orbit-attempt-epoch") == "2"
            return httpx.Response(
                200,
                json={
                    "workspace_id": "ws-1",
                    "rel_path": "src/a.rs",
                    "file_version": 1,
                    "content_sha256": "a" * 64,
                    "exists": True,
                },
            )
        if request.method == "POST" and path == "/v1/workspaces/ws-1/commit":
            body = json.loads(request.content.decode())
            if body.get("diff_text") == "CONFLICT":
                return httpx.Response(
                    409,
                    json={
                        "code": "WORKSPACE_CONFLICT",
                        "message": "stale read-set",
                        "retryable": False,
                    },
                )
            return httpx.Response(
                200,
                json={
                    "workspace_id": "ws-1",
                    "task_id": "t-1",
                    "attempt_epoch": 2,
                    "status": "applied",
                    "committed_files": [],
                    "conflicts": [],
                },
            )
        if request.method == "POST" and path == "/v1/receipts/rcpt-1/verify":
            return httpx.Response(
                200,
                json={
                    "receipt_id": "rcpt-1",
                    "result": {
                        "valid": True,
                        "status": "verified",
                        "detail": "ok",
                        "signer_kid": "kid-1",
                        "signer_trust_tier": "isolated_process",
                    },
                },
            )
        if request.method == "POST" and path == "/v1/workspaces/ws-1/recover/preview":
            return httpx.Response(
                200,
                json={
                    "preview": {
                        "target_task_id": "t-1",
                        "workspace_id": "ws-1",
                        "scope": "local_workspace_only",
                        "status": "partial_local_only",
                        "file_actions": [{"action": "restore_content", "rel_path": "src/a.rs"}],
                        "saga_compensations": [],
                        "irreversible_effects": [
                            {
                                "effect_id": "eff-1",
                                "capability": "mail:send",
                                "status": "OUTCOME_UNKNOWN",
                            }
                        ],
                    }
                },
            )
        if request.method == "POST" and path == "/v1/workspaces/ws-1/recover/revert":
            return httpx.Response(
                200,
                json={
                    "recovery_id": "rec-1",
                    "workspace_id": "ws-1",
                    "target_task_id": "t-1",
                    "status": "partial_local_only",
                    "reverted_files": [{"rel_path": "src/a.rs"}],
                    "skipped_dependency_conflicts": [],
                    "compensated_sagas": [],
                    "untouched_irreversible_effects": [{"effect_id": "eff-1"}],
                    "badges": ["REVERTED_LOCAL", "IRREVERSIBLE_EXTERNAL"],
                },
            )
        if request.method == "GET" and path == "/v1/evidence/action-outcomes":
            return httpx.Response(200, json={"evidence": [{"action_class": "workspace.commit"}]})
        if request.method == "POST" and path == "/v1/tasks/t-1/replay/honest":
            return httpx.Response(
                200,
                json={
                    "mode": "forensic_inspect",
                    "source_task_id": "t-1",
                    "forked_task_id": None,
                    "base_tree_sha": "b" * 64,
                    "replayed_steps": ["step-1"],
                    "skipped_committed_effects": [],
                    "zero_external_io": True,
                },
            )
        return httpx.Response(404, json={"code": "NOT_FOUND", "message": path})

    return httpx.MockTransport(handler)


def test_sync_f1_models_workspace_conflict_receipt_and_recovery() -> None:
    transport = _transport_for_f1()
    client = OrbitClient(base_url="http://orbit.test")
    client._client = httpx.Client(base_url="http://orbit.test", transport=transport)
    try:
        ws = WorkspaceDto.model_validate(
            client.register_workspace(
                "repo", "/tmp/repo", enforcement_policy="allow_dev_fallback"
            )
        )
        assert ws.workspace_id == "ws-1"
        assert len(client.list_workspaces()["workspaces"]) == 1

        rd = client.workspace_read("ws-1", "src/a.rs", task_id="t-1", attempt_epoch=2)
        assert rd["file_version"] == 1

        cm = WorkspaceCommitResponse.model_validate(
            client.workspace_commit("ws-1", [], task_id="t-1", attempt_epoch=2)
        )
        assert cm.status == "applied"

        with pytest.raises(OrbitError):
            client.workspace_commit(
                "ws-1", [], task_id="t-1", attempt_epoch=2, diff_text="CONFLICT"
            )

        env = RunReceiptEnvelope.model_validate(
            {
                "schema_version": "orbit.receipt.v1",
                "signer_kid": "kid-1",
                "signer_seq": 1,
                "signature_hex": "00" * 64,
                "payload": {"receipt_id": "rcpt-1"},
            }
        )
        assert env.signer_kid == "kid-1"

        ver = VerifyReceiptResponse.model_validate(client.verify_receipt("rcpt-1"))
        assert ver.result.valid is True
        assert ver.result.signer_trust_tier == "isolated_process"

        prev = RecoveryPreviewResponse.model_validate(
            client.preview_recovery(
                "ws-1",
                "t-1",
                scope="local_workspace_only",
                acknowledge_irreversible_effects=True,
            )
        )
        assert len(prev.preview.irreversible_effects) == 1

        exe = ExecuteRecoveryResponse.model_validate(
            client.execute_recovery(
                "ws-1",
                "t-1",
                scope="local_workspace_only",
                acknowledge_irreversible_effects=True,
            )
        )
        assert "REVERTED_LOCAL" in exe.badges
        assert "IRREVERSIBLE_EXTERNAL" in exe.badges

        ev = client.list_action_outcome_evidence(task_id="t-1")
        assert ev["evidence"][0]["action_class"] == "workspace.commit"

        rep = HonestReplayResponse.model_validate(
            client.honest_replay("t-1", mode="forensic_inspect")
        )
        assert rep.zero_external_io is True
    finally:
        client.close()


def test_async_f1_helpers() -> None:
    async def _run() -> None:
        transport = _transport_for_f1()
        client = AsyncOrbitClient(base_url="http://orbit.test")
        client._client = httpx.AsyncClient(base_url="http://orbit.test", transport=transport)
        try:
            ws_list = await client.list_workspaces()
            assert ws_list["workspaces"][0]["workspace_id"] == "ws-1"
            ver = await client.verify_receipt("rcpt-1")
            assert ver["result"]["valid"] is True
            rep = await client.honest_replay("t-1", mode="forensic_inspect")
            assert rep["zero_external_io"] is True
        finally:
            await client.close()

    asyncio.run(_run())
