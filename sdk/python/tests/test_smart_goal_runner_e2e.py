"""Unit tests for Smart Goal Runner & Agent Role Cards in orbit_sdk."""

from __future__ import annotations

import json
from uuid import uuid4

import httpx

from orbit_sdk import GoalExecutionMode, GoalStatus, OrbitClient


def test_register_agent_role_card_and_run_goal() -> None:
    agent_id = uuid4()
    goal_id = uuid4()
    workflow_id = uuid4()
    task_id = uuid4()
    seen: list[tuple[str, str, dict | None]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        body = json.loads(request.content.decode()) if request.content else None
        seen.append((request.method, request.url.path, body))
        if request.method == "POST" and request.url.path == "/v1/agents":
            assert body is not None
            assert body["description"] == "Writes Python scripts"
            assert body["skills"] == ["python", "coding"]
            return httpx.Response(
                201,
                json={
                    "agent_id": str(agent_id),
                    "version": "1.0.0",
                    "name": "coder",
                    "runtime": "python",
                    "entrypoint": "coder:run",
                    "checkpoint_schema_version": 1,
                    "status": "active",
                    "created_at": "2026-12-27T00:00:00Z",
                    "description": body["description"],
                    "skills": body["skills"],
                },
            )
        if request.method == "POST" and request.url.path == "/v1/goals":
            assert body is not None
            assert body["goal"] == "Write a python fibonacci script"
            assert body["mode"] == "auto"
            return httpx.Response(
                202,
                json={
                    "goal_id": str(goal_id),
                    "tenant_id": "u_py_test",
                    "goal": body["goal"],
                    "mode": "auto",
                    "routing_decision": {
                        "kind": "single_agent_fast_path",
                        "agent_id": str(agent_id),
                        "reason": "single-domain match",
                    },
                    "status": "running",
                    "workflow_id": str(workflow_id),
                    "root_task_id": str(task_id),
                    "created_at": "2026-12-27T00:00:00Z",
                    "updated_at": "2026-12-27T00:00:00Z",
                },
            )
        if request.method == "GET" and request.url.path == f"/v1/goals/{goal_id}":
            return httpx.Response(
                200,
                json={
                    "goal_id": str(goal_id),
                    "tenant_id": "u_py_test",
                    "goal": "Write a python fibonacci script",
                    "mode": "auto",
                    "routing_decision": {
                        "kind": "single_agent_fast_path",
                        "agent_id": str(agent_id),
                        "reason": "single-domain match",
                    },
                    "status": "completed",
                    "workflow_id": str(workflow_id),
                    "root_task_id": str(task_id),
                    "final_output": {"code": "def fib(n): ..."},
                    "created_at": "2026-12-27T00:00:00Z",
                    "updated_at": "2026-12-27T00:00:01Z",
                    "completed_at": "2026-12-27T00:00:01Z",
                },
            )
        if request.method == "GET" and request.url.path == "/v1/goals":
            return httpx.Response(200, json={"goals": []})
        return httpx.Response(404, json={"code": "NOT_FOUND", "message": "nope"})

    transport = httpx.MockTransport(handler)
    with OrbitClient(
        base_url="http://orbit.test",
        api_key="orb_proj_test",
    ) as client:
        client._client = httpx.Client(base_url="http://orbit.test", transport=transport)
        agent = client.register_agent(
            agent_id=agent_id,
            version="1.0.0",
            name="coder",
            runtime="python",
            entrypoint="coder:run",
            description="Writes Python scripts",
            skills=["python", "coding"],
        )
        assert agent.skills == ["python", "coding"]

        goal = client.run_goal(
            "Write a python fibonacci script",
            mode=GoalExecutionMode.AUTO,
            wait=False,
        )
        assert goal.status == GoalStatus.RUNNING
        assert goal.routing_decision["kind"] == "single_agent_fast_path"

        fetched = client.get_goal(goal.goal_id)
        assert fetched.status == GoalStatus.COMPLETED
        assert fetched.final_output == {"code": "def fib(n): ..."}

        listed = client.list_goals()
        assert listed.goals == []
