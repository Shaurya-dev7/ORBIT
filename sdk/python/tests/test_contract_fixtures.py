"""Golden JSON contract parity tests against `protocol/schemas/v1/*.json`."""

from __future__ import annotations

from pathlib import Path

from orbit_sdk.models import (
    ApiErrorResponse,
    IpcEnvelope,
    RegisterAgentRequest,
    SubmitTaskRequest,
)

SCHEMAS_DIR = Path(__file__).resolve().parents[3] / "protocol" / "schemas" / "v1"


def test_golden_v1_fixtures_roundtrip() -> None:
    reg_raw = (SCHEMAS_DIR / "register_agent_request.json").read_text(encoding="utf-8")
    reg = RegisterAgentRequest.model_validate_json(reg_raw)
    assert reg == RegisterAgentRequest.model_validate_json(reg.model_dump_json())

    sub_raw = (SCHEMAS_DIR / "submit_task_request.json").read_text(encoding="utf-8")
    sub = SubmitTaskRequest.model_validate_json(sub_raw)
    assert sub == SubmitTaskRequest.model_validate_json(sub.model_dump_json())

    ipc_raw = (SCHEMAS_DIR / "ipc_envelope_dispatch.json").read_text(encoding="utf-8")
    ipc = IpcEnvelope.model_validate_json(ipc_raw)
    assert ipc == IpcEnvelope.model_validate_json(ipc.model_dump_json())

    err_raw = (SCHEMAS_DIR / "api_error_response.json").read_text(encoding="utf-8")
    err = ApiErrorResponse.model_validate_json(err_raw)
    assert err.code == "STALE_EPOCH"
    assert err.retryable is False
