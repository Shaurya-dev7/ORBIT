"""End-to-end Python SDK unit & mock-HTTP tests for Phase U3 security primitives."""

from __future__ import annotations

import json
import threading
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from uuid import uuid4

import httpx

from orbit_sdk import (
    OrbitClient,
    QuarantinedExtractPolicy,
    QuarantinedExtractResponse,
    TaskContext,
)
from orbit_sdk.models import CapabilityGrantDto


def test_capability_grant_dto_bound_params_serialization() -> None:
    grant = CapabilityGrantDto(
        grant_id=uuid4(),
        capability={
            "kind": "mcp_tool",
            "server": "email",
            "tool": "send",
            "wildcard_policy": "deny",
        },
        expires_at=datetime.now(UTC) + timedelta(hours=1),
        bound_params={"to": "finance@acme.com", "tier": "prod"},
    )
    dumped = grant.model_dump(mode="json")
    assert dumped["bound_params"] == {"to": "finance@acme.com", "tier": "prod"}


def test_quarantined_extract_client_and_task_context() -> None:
    captured_requests: list[dict] = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            return

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length).decode("utf-8"))
            captured_requests.append({"path": self.path, "body": body})
            resp = {
                "extracted": {"vendor": "Acme", "amount_usd": 42.5},
                "have_enough_information": True,
                "model_id": body.get("model", "u3-model"),
                "provider_id": "openai",
                "token_usage": {"prompt_tokens": 10, "completion_tokens": 5},
            }
            payload = json.dumps(resp).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    try:
        base_url = f"http://127.0.0.1:{srv.server_address[1]}"
        tid = uuid4()
        schema = {
            "type": "object",
            "properties": {"vendor": {"type": "string"}, "amount_usd": {"type": "number"}},
            "required": ["vendor", "amount_usd"],
            "additionalProperties": False,
        }
        policy = QuarantinedExtractPolicy(
            max_input_bytes=32768,
            max_string_field_chars=256,
            max_fields=16,
            require_enum_or_primitive=True,
        )

        with OrbitClient(base_url=base_url) as client:
            res = client.quarantined_extract(
                task_id=tid,
                attempt_epoch=1,
                model="u3-model",
                untrusted_text="Invoice from Acme $42.50",
                extraction_goal="Extract vendor and amount",
                output_schema=schema,
                policy=policy,
            )
            assert isinstance(res, QuarantinedExtractResponse)
            assert res.extracted == {"vendor": "Acme", "amount_usd": 42.5}
            assert res.have_enough_information is True

            with httpx.Client(base_url=base_url) as http_client:
                ctx = TaskContext(
                    ipc=None,  # type: ignore[arg-type]
                    task_id=tid,
                    attempt_epoch=2,
                    task_input={},
                    http_client=http_client,
                )
                res2 = ctx.quarantined_extract(
                    model="u3-model",
                    untrusted_text="Invoice from Acme $42.50",
                    extraction_goal="Extract vendor and amount",
                    output_schema=schema,
                    gateway_url=base_url,
                )
                assert res2.extracted["vendor"] == "Acme"

        assert len(captured_requests) == 2
        assert captured_requests[0]["path"] == "/v1/quarantine/extract"
        assert captured_requests[0]["body"]["attempt_epoch"] == 1
        assert captured_requests[1]["body"]["attempt_epoch"] == 2
    finally:
        srv.shutdown()
        srv.server_close()
