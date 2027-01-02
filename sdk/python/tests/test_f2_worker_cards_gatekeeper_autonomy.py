"""Contract & mock-HTTP tests for Feature 2 (Worker Cards, Gatekeeper, Earned Autonomy)."""

from __future__ import annotations

import asyncio

import httpx

from orbit_sdk import AsyncOrbitClient, OrbitClient, TaskContext


def _transport_for_f2() -> httpx.MockTransport:
    def handler(request: httpx.Request) -> httpx.Response:
        path = request.url.path
        if request.method == "POST" and path == "/v1/worker-cards":
            return httpx.Response(
                201,
                json={
                    "card_id": "wc-1",
                    "slug": "fixer",
                    "version_seq": 1,
                    "card_digest": "a" * 64,
                },
            )
        if request.method == "POST" and path == "/v1/worker-cards/validate":
            return httpx.Response(200, json={"valid": True, "card_digest": "a" * 64})
        if request.method == "GET" and path == "/v1/worker-cards":
            return httpx.Response(200, json={"worker_cards": [{"card_id": "wc-1"}]})
        if request.method == "GET" and path == "/v1/worker-cards/wc-1":
            return httpx.Response(200, json={"card_id": "wc-1", "status": "active"})
        if request.method == "GET" and path == "/v1/worker-cards/wc-1/a2a-card":
            return httpx.Response(200, json={"orbit_card_digest": "a" * 64})
        if request.method == "POST" and path == "/v1/worker-cards/wc-1/revoke":
            return httpx.Response(200, json={"card_id": "wc-1", "status": "revoked"})
        if request.method == "POST" and path == "/v1/tasks/t-1/verifier-attestations":
            return httpx.Response(201, json={"attestation": {"verdict": "pass"}})
        if request.method == "POST" and path == "/v1/gatekeeper/evaluate":
            return httpx.Response(
                200, json={"verdict": {"decision": "approved"}, "release_token": "orb_rel_123"}
            )
        if request.method == "GET" and path == "/v1/gatekeeper/tokens":
            return httpx.Response(200, json={"tokens": []})
        if request.method == "GET" and path == "/v1/worker-cards/wc-1/autonomy":
            return httpx.Response(200, json={"stage": "stage_a_baseline", "by_risk": []})
        if request.method == "POST" and path == "/v1/worker-cards/wc-1/promotions":
            return httpx.Response(201, json={"request_id": "pr-1", "status": "pending"})
        if request.method == "GET" and path == "/v1/autonomy/promotions":
            return httpx.Response(200, json={"promotions": [{"request_id": "pr-1"}]})
        if request.method == "POST" and path == "/v1/autonomy/promotions/pr-1/decide":
            return httpx.Response(200, json={"request_id": "pr-1", "status": "approved"})
        if request.method == "POST" and path == "/v1/worker-cards/wc-1/evaluate-drift":
            return httpx.Response(200, json={"demoted": False})
        if request.method == "GET" and path == "/v1/worker-cards/wc-1/audit-log":
            return httpx.Response(200, json={"entries": []})
        if request.method == "POST" and path == "/v1/schedules":
            return httpx.Response(201, json={"schedule_id": "sc-1"})
        if request.method == "GET" and path == "/v1/schedules":
            return httpx.Response(200, json={"schedules": [{"schedule_id": "sc-1"}]})
        if request.method == "POST" and path == "/v1/schedules/sc-1/trigger":
            return httpx.Response(200, json={"dispatched": True, "audit_probe": False})
        if request.method == "POST" and path == "/v1/tools/invoke":
            assert request.headers.get("x-orbit-release-token") == "orb_rel_123"
            return httpx.Response(200, json={"status": "ok", "output": {}})
        return httpx.Response(404, json={"code": "NOT_FOUND", "message": path})

    return httpx.MockTransport(handler)


def test_sync_and_async_f2_helpers_and_release_token_forwarding() -> None:
    transport = _transport_for_f2()
    client = OrbitClient(base_url="http://orbit.test")
    client._client = httpx.Client(base_url="http://orbit.test", transport=transport)
    try:
        assert client.register_worker_card(manifest_yaml="slug: fixer")["card_id"] == "wc-1"
        assert client.validate_worker_card(manifest_yaml="slug: fixer")["valid"] is True
        assert len(client.list_worker_cards()["worker_cards"]) == 1
        assert client.get_worker_card("wc-1")["status"] == "active"
        assert client.get_worker_card_a2a("wc-1")["orbit_card_digest"] == "a" * 64
        assert client.revoke_worker_card("wc-1", "test")["status"] == "revoked"
        assert client.record_verifier_attestation("t-1", {})["attestation"]["verdict"] == "pass"
        assert client.evaluate_gatekeeper({})["release_token"] == "orb_rel_123"
        assert client.list_gatekeeper_tokens()["tokens"] == []
        assert client.get_card_autonomy("wc-1")["stage"] == "stage_a_baseline"
        assert client.request_trust_promotion("wc-1", {})["request_id"] == "pr-1"
        assert len(client.list_trust_promotions()["promotions"]) == 1
        assert client.decide_trust_promotion("pr-1", approve=True)["status"] == "approved"
        assert client.evaluate_card_drift("wc-1")["demoted"] is False
        assert client.list_card_audit_log("wc-1")["entries"] == []
        assert client.create_card_schedule({})["schedule_id"] == "sc-1"
        assert len(client.list_card_schedules()["schedules"]) == 1
        assert client.trigger_card_schedule("sc-1")["dispatched"] is True

        from unittest.mock import MagicMock
        from uuid import UUID

        ctx = TaskContext(
            ipc=MagicMock(),
            task_id=UUID("00000000-0000-0000-0000-000000000001"),
            attempt_epoch=1,
            task_input={},
            http_client=client._client,
        )
        res = ctx.tool(
            "s1",
            "deploy.prod",
            {},
            release_token="orb_rel_123",
            gateway_url="http://orbit.test",
        )
        assert res["status"] == "ok"
    finally:
        client.close()

    async def _run() -> None:
        ac = AsyncOrbitClient(base_url="http://orbit.test")
        ac._client = httpx.AsyncClient(base_url="http://orbit.test", transport=transport)
        try:
            assert (await ac.list_worker_cards())["worker_cards"][0]["card_id"] == "wc-1"
            assert (await ac.get_card_autonomy("wc-1"))["stage"] == "stage_a_baseline"
            assert (await ac.list_card_schedules())["schedules"][0]["schedule_id"] == "sc-1"
        finally:
            await ac.close()

    asyncio.run(_run())
