"""Minimal local self-test script exercising ORBIT's gateway + durable SDK + 402 credit gate."""

from __future__ import annotations

import os
import sys
import uuid

import httpx

from orbit_sdk import OrbitClient


def main() -> int:
    api_key = os.environ.get("ORBIT_API_KEY", "").strip()
    if not api_key:
        print(
            "Error: set ORBIT_API_KEY in your environment (minted from ORBIT Cloud).",
            file=sys.stderr,
        )
        return 1

    base_url = os.environ.get("ORBIT_BASE_URL", "http://127.0.0.1:8080/v1").rstrip("/")
    root_url = base_url[:-3] if base_url.endswith("/v1") else base_url
    model = os.environ.get("ORBIT_TEST_MODEL", "gpt-4o-mini")

    print(f"[1/2] Calling ORBIT LLM Gateway ({base_url}/chat/completions) with model={model}...")
    headers = {
        "Authorization": f"Bearer {api_key}",
        "Content-Type": "application/json",
        "x-orbit-task-id": f"selftest-{uuid.uuid4().hex[:8]}",
        "x-orbit-attempt-epoch": "1",
    }
    payload = {
        "model": model,
        "messages": [{"role": "user", "content": "Reply with two words: ORBIT ready."}],
        "max_tokens": 24,
    }

    with httpx.Client(timeout=30.0) as http:
        resp = http.post(f"{base_url}/chat/completions", headers=headers, json=payload)
        remaining = resp.headers.get("X-Orbit-Credits-Remaining-Nano-Usd")
        print(f"  HTTP {resp.status_code} | X-Orbit-Credits-Remaining-Nano-Usd: {remaining}")
        if resp.status_code == 402:
            body = resp.json()
            print(f"  Blocked as expected: {body.get('code')} - {body.get('message')}")
            return 0
        if resp.status_code >= 400:
            print(f"  Gateway error: {resp.text}")
        else:
            data = resp.json()
            content = (
                data.get("choices", [{}])[0].get("message", {}).get("content", "<no content>")
            )
            print(f"  Assistant: {content}")

    print(f"[2/2] Running durable orbit-sdk task against {root_url}...")
    with OrbitClient(base_url=root_url, api_key=api_key) as client:
        agent_id = uuid.uuid4()
        wf_id = uuid.uuid4()
        agent = client.register_agent(
            agent_id=agent_id,
            version="1.0.0",
            name=f"self-test-agent-{uuid.uuid4().hex[:6]}",
            runtime="python",
            entrypoint="self_test:main",
            capability_ceiling=["llm:infer"],
        )
        task = client.submit_task(
            workflow_id=wf_id,
            agent_id=agent.id,
            agent_version=agent.version,
            idempotency_key=f"self-test-{uuid.uuid4().hex[:12]}",
            input_data={"goal": "Self-test durable checkpoint step", "check": "local_self_test"},
        )
        print(f"  Submitted durable task_id={task.id} state={task.state}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
